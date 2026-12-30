//! Procedural 3D pear-shaped chubby mochi cat geometry (~6.9k vertices), 8-breed coat & eye
//! style resolver, `CatPose` limb/tail/pendulum kinematics, and deterministic `CatAnchors3d`
//! **Wardrobe Loadout** attachment matrices (ADR 0008, ADR 0010).

#![forbid(unsafe_code)]

use core::f32::consts::{PI, TAU};

use kurocat_core::keyboard::resolve_65_key_spec;
use kurocat_core::{
    breed_palette, canonical_breed_id, is_fluffy_plush_breed, CatPose, CollarColor, CompanionProp,
    NameTagMaterial, PawSide, PetExpression,
};

use crate::cat_draw::scene_effective_opacity;
use crate::renderer::RenderScene;

use super::fish_tag::fish_tag_is_dark_face;
use super::mesh::{
    add3, build_camera_view_proj, cross3, dot3, hex_rgb, length3, lerp, lerp3, mat3_mul_vec3,
    mat3_rotation_yxz, mat4_mul, mat4_transform_point3, mat4_translation, mat4_trs_yxz, normalize3,
    rgba_to_rgb_f32, scale3, smoothstep, sub3,
};
use super::props_mesh::{
    guest_prop_paw_targets_3d, keyboard_uv_world_target_3d, keyboard_uv_world_target_3d_at,
    keycap_world_target_3d, pointer_world_target_3d, GUEST_KEYBOARD_CENTER_X,
};
use super::wardrobe_mesh::{ear_tuck_profile_for_loadout, EarTuckProfile};

/// Interleaved `f32` count per 3D vertex (`pos.xyz`, `normal.xyz`, `rest.xyz`, `along`, `part_id`).
pub const CAT_VERTEX_FLOATS: usize = 11;

/// Official KuroCat 3D seated pear-body crown height (`y = 0.0` at desk base -> `1.98` at crown).
pub const BODY_H: f32 = 1.98;

/// Official KuroCat 3D head rotation center inside the unified Lathe silhouette.
pub const HEAD_CY: f32 = 1.56;

/// Official KuroCat 3D collar rest height on the plush neck (`r ≈ 0.57`).
pub const COLLAR_Y: f32 = 1.32;

/// Official KuroCat 3D front-to-back depth ratio baked into the Lathe mesh (`z = r * cos * 0.82`).
pub const Z_SCALE: f32 = 0.82;

/// Exact GPU spine weight at `HEAD_CY` (`smoothstep(0.14, 1.75, 1.56).powf(1.45)`).
pub const W_HEAD_SPINE: f32 = 0.944_671;

/// Exact GPU vertical sink weight at `HEAD_CY` (`smoothstep(0.18, 1.98, 1.56)`).
pub const S_HEAD_SINK: f32 = 0.862_074_1;

/// World X offset of the main pet (`cat_cx = 164 / 315` in canonical logical design space).
pub const MAIN_CAT_WORLD_X: f32 = 0.088;

/// World X offset of a visiting guest pet (`cat_cx = 157.5 / 315` centered).
pub const GUEST_CAT_WORLD_X: f32 = 0.0;

// Fur shader `part_id` tags (`a_meta.y`)
pub const PART_BODY: f32 = 0.0;
pub const PART_EAR_LEFT: f32 = 1.0;
pub const PART_EAR_RIGHT: f32 = 2.0;
pub const PART_ARM_LEFT: f32 = 3.0;
pub const PART_ARM_RIGHT: f32 = 4.0;
pub const PART_TAIL: f32 = 5.0;
pub const PART_PAW: f32 = 6.0;
pub const PART_SOLID_OR_DECAL: f32 = 7.0;

/// Maximum vertex budget for the complete procedural 3D chubby mochi cat (excluding desk props
/// and optional toggleable `PlushShells`).
pub const MAX_CAT_VERTEX_BUDGET: usize = 8_200;

/// Minimum expected vertex count ensuring smooth curved 4x MSAA silhouettes.
pub const MIN_CAT_VERTEX_BUDGET: usize = 4_500;

/// Volumetric body fur shell layer fractions (`4` outer shells).
pub const BODY_PLUSH_SHELL_FRACS: [f32; 4] = [0.25, 0.50, 0.75, 1.0];

/// Volumetric ear fur shell layer fractions (`3` outer shells per ear).
pub const EAR_PLUSH_SHELL_FRACS: [f32; 3] = [0.33, 0.67, 1.0];

/// Canonical world-space normal extrusion thickness of the outermost `1.0` `PlushShells` layer.
pub const BASE_PLUSH_SHELL_THICKNESS: f32 = 0.044;

/// Official 14-point pear-shaped chubby mochi Lathe control profile `(radius, y)`.
///
/// Widest thighs `0.80` vs rounded cheeks `0.65` (`thigh / cheek = 1.2308`), plush full neck `0.57`.
pub const PEAR_PROFILE_CTRL: [(f32, f32); 14] = [
    (0.00, 0.000),
    (0.46, 0.006),
    (0.60, 0.060),
    (0.74, 0.190),
    (0.80, 0.430),
    (0.76, 0.670),
    (0.68, 0.910),
    (0.60, 1.120),
    (0.57, 1.320),
    (0.65, 1.500),
    (0.61, 1.690),
    (0.52, 1.870),
    (0.34, 1.948),
    (0.00, BODY_H),
];

/// Shorter, rounder Lathe ear control profile `(radius, y)` (`0.390 / 1.98 = 19.70%` of body height).
pub const EAR_PROFILE_CTRL: [(f32, f32); 9] = [
    (0.000, -0.050),
    (0.225, -0.050),
    (0.212, 0.025),
    (0.185, 0.115),
    (0.142, 0.200),
    (0.092, 0.268),
    (0.045, 0.314),
    (0.016, 0.334),
    (0.000, 0.340),
];

/// Indexed sub-mesh slice inside an interleaved `CatVertex3d` + `u16` index buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MeshRange {
    pub first_index: i32,
    pub index_count: i32,
    pub first_vertex: usize,
    pub vertex_count: usize,
}

/// Static GPU-resident 3D cat & placeholder-desk mesh buffers built once on GL pipeline init.
#[derive(Debug, Clone)]
pub struct StaticCatMesh3d {
    pub vertices: Vec<f32>,
    pub indices: Vec<u16>,
    pub body: MeshRange,
    pub ear_left: MeshRange,
    pub ear_right: MeshRange,
    pub eye_left: MeshRange,
    pub eye_right: MeshRange,
    pub blush_left: MeshRange,
    pub blush_right: MeshRange,
    pub nose: MeshRange,
    pub whiskers: MeshRange,
    pub blep_tongue: MeshRange,
    pub yawn_cavity: MeshRange,
    pub yawn_tongue: MeshRange,
    pub forepaw_unit: MeshRange,
    pub forepaw_toes: MeshRange,
    pub forepaw_pads: MeshRange,
    pub hindpaw_unit: MeshRange,
    pub hindpaw_pads: MeshRange,
    pub collar_strap: MeshRange,
    pub bell_body: MeshRange,
    pub bell_loop: MeshRange,
    pub bell_slit: MeshRange,
    pub fish_plaque: MeshRange,
    pub fish_ring: MeshRange,
    pub fish_detail: MeshRange,
    /// Total static vertex count belonging to the cat itself (including 2x instanced paws).
    pub logical_cat_static_vertices: usize,
}

/// Volumetric multi-layer plush fur shells (`4` body shells + `3` shells per ear) extruded along
/// surface normals with face-area clearing so eyes, nose, mouth, blep, and blush remain crisp.
#[derive(Debug, Clone)]
pub struct PlushShellsMesh3d {
    pub vertices: Vec<f32>,
    pub indices: Vec<u16>,
    pub body_shells: [MeshRange; 4],
    pub ear_left_shells: [MeshRange; 3],
    pub ear_right_shells: [MeshRange; 3],
}

impl PlushShellsMesh3d {
    #[inline]
    pub fn vertex_count(&self) -> usize {
        self.vertices.len() / CAT_VERTEX_FLOATS
    }
}

/// Dynamic per-frame 3D curved tube meshes (cubic-Bezier forelimbs, 6-point Catmull-Rom tail,
/// curved closed mouth, and pose-driven left/right 3D eyebrows) generated deterministically from [`CatPose`].
#[derive(Debug, Clone, Default)]
pub struct DynamicCatMesh3d {
    pub vertices: Vec<f32>,
    pub indices: Vec<u16>,
    pub arm_left: MeshRange,
    pub arm_right: MeshRange,
    pub tail: MeshRange,
    pub closed_mouth: MeshRange,
    pub eyebrow_left: MeshRange,
    pub eyebrow_right: MeshRange,
}

impl DynamicCatMesh3d {
    /// Pre-allocate scratch storage for zero per-frame heap allocations.
    pub fn with_capacity() -> Self {
        Self {
            vertices: Vec::with_capacity(1_400 * CAT_VERTEX_FLOATS),
            indices: Vec::with_capacity(8_400),
            ..Self::default()
        }
    }

    #[inline]
    pub fn vertex_count(&self) -> usize {
        self.vertices.len() / CAT_VERTEX_FLOATS
    }
}

/// Deterministic 4x4 column-major **Wardrobe Loadout** attachment matrices computed from [`CatPose`]
/// for Tickets #32 and #33 (`headTop`, `face`, and `neck` slots).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CatAnchors3d {
    /// Cat root transform on the desk (`y = 0` seated base + mouse-follow scoot + scruff lift/roll).
    pub cat_root: [f32; 16],
    /// Rigid head pivot transform at `HEAD_CY = 1.56` (`Ry(yaw) * Rx(pitch) * Rz(roll)`).
    pub head_mount: [f32; 16],
    /// Crown anchor (`headTop` slot: hats, beret, halo, sprout, bucket/chef/straw/witch hats & `.glb`).
    pub head_top: [f32; 16],
    /// Nose-bridge / eye-line anchor (`face` slot: pixel-shades, round-glasses & `.glb`).
    pub face: [f32; 16],
    /// Front-collar anchor (`neck` slot: red-bowtie & `.glb`).
    pub neck: [f32; 16],
}

/// Rest-space coat & analytical eye palette for one of the 8 built-in KuroCat breeds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BreedStyle3d {
    pub fur: [f32; 3],
    pub light: [f32; 3],
    pub dark: [f32; 3],
    pub patch_a: [f32; 3],
    pub patch_b: [f32; 3],
    pub point: [f32; 3],
    pub inner: [f32; 3],
    pub paw_color: [f32; 3],
    pub toe_color: [f32; 3],
    pub paw_pad_rgb: [f32; 3],
    pub ear_outer: [f32; 3],
    pub tail_tip: [f32; 3],
    /// `(stripes, muzzle, bib, calico)`
    pub flags_a: [f32; 4],
    /// `(tuxedo, points, inner_amt, is_dark_fur)`
    pub flags_b: [f32; 4],
    /// `(ear_outer_amt, tail_stripes, tail_gradient, tail_tip_amt)`
    pub flags_c: [f32; 4],
    /// `(plush_amt, plush_silver, plush_ghost)`
    pub plush: [f32; 3],
    pub plume_tail: bool,

    pub eye_top: [f32; 3],
    pub eye_bottom: [f32; 3],
    pub right_eye_top: [f32; 3],
    pub right_eye_bottom: [f32; 3],
    pub pupil_col: [f32; 3],
    pub lid_col: [f32; 3],
    /// `(round_pupil, catchlight_style, limbal_amt, upper_lash)`
    pub eye_style: [f32; 4],
    pub eyeliner_amt: f32,

    pub nose_rgb: Option<[f32; 3]>,
    pub mouth_rgb: Option<[f32; 3]>,
    pub eyebrow_rgb: [f32; 3],
    pub eyebrow_alpha: f32,
    pub whisker_rgb: [f32; 3],
    pub whisker_alpha: f32,
    pub blush_rgb: [f32; 3],
    pub base_blush_alpha: f32,
}

/// Studio metallic / enamel material finish `(base_rgb, rim_rgb, [spec_strength, spec_power, rim_strength])`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StudioMaterial3d {
    pub base_rgb: [f32; 3],
    pub rim_rgb: [f32; 3],
    pub params: [f32; 3],
}

/// Complete evaluated per-frame 3D cat transforms, shader uniforms, and dynamic limb/tail state.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EvaluatedCatFrame3d {
    pub view: [f32; 16],
    pub proj: [f32; 16],
    pub view_proj: [f32; 16],
    pub anchors: CatAnchors3d,

    pub breed_style: BreedStyle3d,
    pub opacity: f32,

    /// `(bend_x, bend_z, squash_sink, belly_swell)`
    pub u_bend: [f32; 4],
    /// `(pitch, yaw, roll)`
    pub u_head_rot: [f32; 3],
    /// `(scruff_stretch_y, sleep_loaf_z, scruff_slim)`
    pub u_torso_extra: [f32; 3],

    pub ear_tuck: EarTuckProfile,
    pub ear_left_model: [f32; 16],
    pub ear_right_model: [f32; 16],

    pub forepaw_left_model: [f32; 16],
    pub forepaw_right_model: [f32; 16],
    pub hindpaw_left_model: [f32; 16],
    pub hindpaw_right_model: [f32; 16],

    pub forepaw_left_world: [f32; 3],
    pub forepaw_right_world: [f32; 3],
    pub shoulder_left_world: [f32; 3],
    pub shoulder_right_world: [f32; 3],
    pub tail_ctrl_world: [[f32; 3]; 6],
    pub tail_radius_scale: f32,

    pub pupil_center: [f32; 2],
    pub pupil_rad: [f32; 2],
    pub catchlight_style: f32,
    /// `(blink_left, happy, boop, angry)`
    pub eye_expr_a_left: [f32; 4],
    /// `(blink_right, happy, boop, angry)`
    pub eye_expr_a_right: [f32; 4],
    /// `(squint, love, dizzy, dizzy_phase)`
    pub eye_expr_b: [f32; 4],
    pub blush_alpha: f32,

    /// `0.0..=1.0` smile morph (`0` = feline `w`, `1` = happy smile)
    pub mouth_smile_amount: f32,
    /// `0.0..=1.0` open yawn / tail-yowl mouth scale (`0` = closed)
    pub open_mouth_amount: f32,
    pub open_mouth_model: [f32; 16],

    /// `0.0..=1.0` playful pink `blep` tongue amount (strictly `0.0` when mouth is open)
    pub blep_amount: f32,
    pub blep_model: [f32; 16],

    /// Pose-driven 3D eyebrow vertical raise, inward angry furrow (`0..=1`), and cheerful arch
    pub brow_raise: f32,
    pub brow_furrow: f32,
    pub brow_arc: f32,

    /// Volumetric `PlushShells` activation & draw parameters (`0` draw calls when disabled or smooth coat)
    pub plush_shells_active: bool,
    pub plush_shell_amount: f32,
    pub plush_shell_scale: f32,
    pub plush_shell_draw_calls: usize,

    pub show_collar: bool,
    pub collar_model: [f32; 16],
    pub collar_mat: StudioMaterial3d,
    pub show_bell: bool,
    pub bell_model: [f32; 16],
    pub show_fish_tag: bool,
    pub fish_tag_model: [f32; 16],
    pub fish_tag_mat: StudioMaterial3d,
    pub fish_tag_glint: f32,
    pub fish_tag_dark_face: bool,

    pub show_desk: bool,
}

/// Resolve the 3D fur & analytical eye palette for any KuroCat `breed_id`.
pub fn resolve_breed_3d_style(breed_id: &str) -> BreedStyle3d {
    let trimmed = breed_id.trim().to_ascii_lowercase();
    if trimmed == "dafeiyu" {
        let pal = breed_palette("dafeiyu");
        return BreedStyle3d {
            fur: rgba_to_rgb_f32(pal.fur_primary),
            light: rgba_to_rgb_f32(pal.belly_muzzle),
            dark: rgba_to_rgb_f32(pal.fur_secondary),
            patch_a: rgba_to_rgb_f32(pal.fur_patch_alt),
            patch_b: rgba_to_rgb_f32(pal.fur_secondary),
            point: rgba_to_rgb_f32(pal.fur_secondary),
            inner: rgba_to_rgb_f32(pal.inner_ear),
            paw_color: rgba_to_rgb_f32(pal.nose_paw_pads),
            toe_color: hex_rgb(0xC9B4AE),
            paw_pad_rgb: hex_rgb(0xF298A6),
            ear_outer: rgba_to_rgb_f32(pal.fur_primary),
            tail_tip: rgba_to_rgb_f32(pal.fur_patch_alt),
            flags_a: [0.0, 1.0, 1.0, 0.0],
            flags_b: [1.0, 0.0, 0.85, 0.0],
            flags_c: [0.0, 0.0, 1.0, 1.0],
            plush: [0.0, 0.0, 0.0],
            plume_tail: false,
            eye_top: hex_rgb(0x2563EB),
            eye_bottom: hex_rgb(0x5CC8FF),
            right_eye_top: hex_rgb(0x2563EB),
            right_eye_bottom: hex_rgb(0x5CC8FF),
            pupil_col: hex_rgb(0x101B36),
            lid_col: hex_rgb(0x1E293B),
            eye_style: [1.0, 2.0, 0.26, 0.0],
            eyeliner_amt: 0.18,
            nose_rgb: Some(hex_rgb(0xEE8E9E)),
            mouth_rgb: Some(hex_rgb(0x24304C)),
            eyebrow_rgb: hex_rgb(0x1D3269),
            eyebrow_alpha: 0.72,
            whisker_rgb: hex_rgb(0xDCE6F7),
            whisker_alpha: 0.60,
            blush_rgb: hex_rgb(0xFF6E94),
            base_blush_alpha: 0.22,
        };
    }

    match canonical_breed_id(breed_id) {
        "black" => BreedStyle3d {
            fur: hex_rgb(0x0D0D0F),
            light: hex_rgb(0x0D0D0F),
            dark: hex_rgb(0x0D0D0F),
            patch_a: hex_rgb(0x0D0D0F),
            patch_b: hex_rgb(0x0D0D0F),
            point: hex_rgb(0x0D0D0F),
            inner: hex_rgb(0x232530),
            paw_color: hex_rgb(0x0F0F13),
            toe_color: hex_rgb(0x2A2D37),
            paw_pad_rgb: hex_rgb(0x3A2E35),
            ear_outer: hex_rgb(0x0D0D0F),
            tail_tip: hex_rgb(0x0D0D0F),
            flags_a: [0.0, 0.0, 0.0, 0.0],
            flags_b: [0.0, 0.0, 0.46, 1.0],
            flags_c: [0.0, 0.0, 0.0, 0.0],
            plush: [0.0, 0.0, 0.0],
            plume_tail: false,
            eye_top: hex_rgb(0xD7F346),
            eye_bottom: hex_rgb(0xBDE62C),
            right_eye_top: hex_rgb(0xD7F346),
            right_eye_bottom: hex_rgb(0xBDE62C),
            pupil_col: hex_rgb(0x0C0D0F),
            lid_col: hex_rgb(0xD4F044),
            eye_style: [0.0, 0.0, 0.28, 0.0],
            eyeliner_amt: 0.12,
            nose_rgb: Some(hex_rgb(0x2C282D)),
            mouth_rgb: Some(hex_rgb(0x363844)),
            eyebrow_rgb: hex_rgb(0x3C404E),
            eyebrow_alpha: 0.80,
            whisker_rgb: hex_rgb(0xD4D8E0),
            whisker_alpha: 0.56,
            blush_rgb: hex_rgb(0xF4889E),
            base_blush_alpha: 0.0,
        },
        "ragdoll" => BreedStyle3d {
            fur: hex_rgb(0xF6F0E6),
            light: hex_rgb(0xFCF9F2),
            dark: hex_rgb(0x7E6C5E),
            patch_a: hex_rgb(0xF6F0E6),
            patch_b: hex_rgb(0xF6F0E6),
            point: hex_rgb(0x9A897D),
            inner: hex_rgb(0xECC2C6),
            paw_color: hex_rgb(0xF8F3EA),
            toe_color: hex_rgb(0xD4C2BA),
            paw_pad_rgb: hex_rgb(0xEE8E9E),
            ear_outer: hex_rgb(0x948377),
            tail_tip: hex_rgb(0x8C7B6F),
            flags_a: [0.0, 1.0, 0.0, 0.0],
            flags_b: [1.0, 1.0, 0.92, 0.0],
            flags_c: [1.0, 0.0, 1.0, 1.0],
            plush: [0.22, 0.48, 0.0],
            plume_tail: true,
            eye_top: hex_rgb(0x244B8F),
            eye_bottom: hex_rgb(0x92D6FF),
            right_eye_top: hex_rgb(0x244B8F),
            right_eye_bottom: hex_rgb(0x92D6FF),
            pupil_col: hex_rgb(0x101624),
            lid_col: hex_rgb(0x2A2E3D),
            eye_style: [1.0, 1.0, 0.30, 1.0],
            eyeliner_amt: 0.42,
            nose_rgb: Some(hex_rgb(0xEE8E9E)),
            mouth_rgb: Some(hex_rgb(0x5C524C)),
            eyebrow_rgb: hex_rgb(0x6E5D52),
            eyebrow_alpha: 0.76,
            whisker_rgb: hex_rgb(0x7E6F64),
            whisker_alpha: 0.56,
            blush_rgb: hex_rgb(0xF492A6),
            base_blush_alpha: 0.16,
        },
        "orange-tabby" => BreedStyle3d {
            fur: hex_rgb(0xEF9E4B),
            light: hex_rgb(0xFFF4E0),
            dark: hex_rgb(0xB75816),
            patch_a: hex_rgb(0xEF9E4B),
            patch_b: hex_rgb(0xEF9E4B),
            point: hex_rgb(0xEF9E4B),
            inner: hex_rgb(0xF4B8AE),
            paw_color: hex_rgb(0xFFF5E4),
            toe_color: hex_rgb(0xD8AD84),
            paw_pad_rgb: hex_rgb(0xEE8D98),
            ear_outer: hex_rgb(0xE38C38),
            tail_tip: hex_rgb(0xB75816),
            flags_a: [1.0, 1.0, 1.0, 0.0],
            flags_b: [0.0, 0.0, 0.95, 0.0],
            flags_c: [0.65, 1.0, 0.0, 1.0],
            plush: [0.0, 0.0, 0.0],
            plume_tail: false,
            eye_top: hex_rgb(0xB96C14),
            eye_bottom: hex_rgb(0xFFD66B),
            right_eye_top: hex_rgb(0xB96C14),
            right_eye_bottom: hex_rgb(0xFFD66B),
            pupil_col: hex_rgb(0x15120E),
            lid_col: hex_rgb(0x6B3B15),
            eye_style: [0.0, 2.0, 0.28, 0.0],
            eyeliner_amt: 0.24,
            nose_rgb: Some(hex_rgb(0xEE8D98)),
            mouth_rgb: Some(hex_rgb(0x86502D)),
            eyebrow_rgb: hex_rgb(0xA65218),
            eyebrow_alpha: 0.78,
            whisker_rgb: hex_rgb(0xFFF9EE),
            whisker_alpha: 0.68,
            blush_rgb: hex_rgb(0xF596A2),
            base_blush_alpha: 0.10,
        },
        "calico" => BreedStyle3d {
            fur: hex_rgb(0xFCFAF4),
            light: hex_rgb(0xFCFAF4),
            dark: hex_rgb(0x35302D),
            patch_a: hex_rgb(0xEA9445),
            patch_b: hex_rgb(0x282425),
            point: hex_rgb(0xFCFAF4),
            inner: hex_rgb(0xF2BCC1),
            paw_color: hex_rgb(0xFCFAF4),
            toe_color: hex_rgb(0xD8C5BE),
            paw_pad_rgb: hex_rgb(0xEF95A2),
            ear_outer: hex_rgb(0x3C3634),
            tail_tip: hex_rgb(0xEA9445),
            flags_a: [0.0, 0.0, 0.0, 1.0],
            flags_b: [0.0, 0.0, 0.95, 0.0],
            flags_c: [0.0, 0.0, 0.0, 0.0],
            plush: [0.0, 0.0, 0.0],
            plume_tail: false,
            eye_top: hex_rgb(0x568D3A),
            eye_bottom: hex_rgb(0xCBE87A),
            right_eye_top: hex_rgb(0x568D3A),
            right_eye_bottom: hex_rgb(0xCBE87A),
            pupil_col: hex_rgb(0x101412),
            lid_col: hex_rgb(0x403632),
            eye_style: [0.0, 2.0, 0.28, 0.0],
            eyeliner_amt: 0.32,
            nose_rgb: Some(hex_rgb(0xEF95A2)),
            mouth_rgb: Some(hex_rgb(0x6B5E57)),
            eyebrow_rgb: hex_rgb(0x4A3D35),
            eyebrow_alpha: 0.76,
            whisker_rgb: hex_rgb(0x85786F),
            whisker_alpha: 0.56,
            blush_rgb: hex_rgb(0xF498A8),
            base_blush_alpha: 0.14,
        },
        "tuxedo" => BreedStyle3d {
            fur: hex_rgb(0x191A1F),
            light: hex_rgb(0xFAF9F5),
            dark: hex_rgb(0x191A1F),
            patch_a: hex_rgb(0x191A1F),
            patch_b: hex_rgb(0x191A1F),
            point: hex_rgb(0x191A1F),
            inner: hex_rgb(0xDFB1B8),
            paw_color: hex_rgb(0xFAF9F5),
            toe_color: hex_rgb(0xC7C0B8),
            paw_pad_rgb: hex_rgb(0xD88795),
            ear_outer: hex_rgb(0x191A1F),
            tail_tip: hex_rgb(0xFAF9F5),
            flags_a: [0.0, 1.0, 1.0, 0.0],
            flags_b: [1.0, 0.0, 0.82, 1.0],
            flags_c: [0.0, 0.0, 0.0, 1.0],
            plush: [0.0, 0.0, 0.0],
            plume_tail: false,
            eye_top: hex_rgb(0x6AB83D),
            eye_bottom: hex_rgb(0xDAF66A),
            right_eye_top: hex_rgb(0x6AB83D),
            right_eye_bottom: hex_rgb(0xDAF66A),
            pupil_col: hex_rgb(0x0D1014),
            lid_col: hex_rgb(0xC8F052),
            eye_style: [0.0, 2.0, 0.28, 0.0],
            eyeliner_amt: 0.20,
            nose_rgb: Some(hex_rgb(0xEE9AA6)),
            mouth_rgb: Some(hex_rgb(0x6B6F7A)),
            eyebrow_rgb: hex_rgb(0xECEAE2),
            eyebrow_alpha: 0.78,
            whisker_rgb: hex_rgb(0xE6E9F0),
            whisker_alpha: 0.64,
            blush_rgb: hex_rgb(0xF492A6),
            base_blush_alpha: 0.10,
        },
        "siamese" => BreedStyle3d {
            fur: hex_rgb(0xEFE3CF),
            light: hex_rgb(0xF7EFE0),
            dark: hex_rgb(0x3B2C23),
            patch_a: hex_rgb(0xEFE3CF),
            patch_b: hex_rgb(0xEFE3CF),
            point: hex_rgb(0x3D2C22),
            inner: hex_rgb(0x9A7E70),
            paw_color: hex_rgb(0x3D2C22),
            toe_color: hex_rgb(0x695244),
            paw_pad_rgb: hex_rgb(0x4A342B),
            ear_outer: hex_rgb(0x3D2C22),
            tail_tip: hex_rgb(0x2C2018),
            flags_a: [0.0, 0.0, 0.0, 0.0],
            flags_b: [0.0, 1.0, 0.64, 0.0],
            flags_c: [0.85, 0.0, 1.0, 1.0],
            plush: [0.0, 0.0, 0.0],
            plume_tail: false,
            eye_top: hex_rgb(0x2462BE),
            eye_bottom: hex_rgb(0x8ED6FF),
            right_eye_top: hex_rgb(0x2462BE),
            right_eye_bottom: hex_rgb(0x8ED6FF),
            pupil_col: hex_rgb(0x0C1220),
            lid_col: hex_rgb(0x2C2019),
            eye_style: [0.0, 2.0, 0.30, 0.0],
            eyeliner_amt: 0.46,
            nose_rgb: Some(hex_rgb(0x2D201A)),
            mouth_rgb: Some(hex_rgb(0x5B453A)),
            eyebrow_rgb: hex_rgb(0x2C1F18),
            eyebrow_alpha: 0.80,
            whisker_rgb: hex_rgb(0x6C5A4F),
            whisker_alpha: 0.56,
            blush_rgb: hex_rgb(0xE89AA6),
            base_blush_alpha: 0.08,
        },
        "white" => BreedStyle3d {
            fur: hex_rgb(0xFAF9F7),
            light: hex_rgb(0xFFFFFF),
            dark: hex_rgb(0xE6E1D8),
            patch_a: hex_rgb(0xFAF9F7),
            patch_b: hex_rgb(0xFAF9F7),
            point: hex_rgb(0xFAF9F7),
            inner: hex_rgb(0xF5C2C9),
            paw_color: hex_rgb(0xFFFFFF),
            toe_color: hex_rgb(0xE6B8C1),
            paw_pad_rgb: hex_rgb(0xF49AA8),
            ear_outer: hex_rgb(0xFAF9F7),
            tail_tip: hex_rgb(0xFAF9F7),
            flags_a: [0.0, 0.45, 0.0, 0.0],
            flags_b: [0.0, 0.0, 0.94, 0.0],
            flags_c: [0.0, 0.0, 0.0, 0.0],
            plush: [0.18, 0.38, 0.0],
            plume_tail: false,
            // Classic odd-eyed Snow White heterochromia: sapphire blue left eye + golden amber right eye
            eye_top: hex_rgb(0x3686DC),
            eye_bottom: hex_rgb(0x98DCFF),
            right_eye_top: hex_rgb(0xCC7A16),
            right_eye_bottom: hex_rgb(0xFFD86B),
            pupil_col: hex_rgb(0x0E1624),
            lid_col: hex_rgb(0x5C534E),
            eye_style: [0.0, 2.0, 0.28, 0.0],
            eyeliner_amt: 0.28,
            nose_rgb: Some(hex_rgb(0xF29AA7)),
            mouth_rgb: Some(hex_rgb(0x746862)),
            eyebrow_rgb: hex_rgb(0xB8ADA6),
            eyebrow_alpha: 0.72,
            whisker_rgb: hex_rgb(0x9A8F88),
            whisker_alpha: 0.50,
            blush_rgb: hex_rgb(0xF69EB0),
            base_blush_alpha: 0.14,
        },
        // "gray" / "british-shorthair"
        _ => BreedStyle3d {
            fur: hex_rgb(0x7B8494),
            light: hex_rgb(0xA4AEBE),
            dark: hex_rgb(0x5A6373),
            patch_a: hex_rgb(0x7B8494),
            patch_b: hex_rgb(0x7B8494),
            point: hex_rgb(0x7B8494),
            inner: hex_rgb(0xD5A7B0),
            paw_color: hex_rgb(0x828B9B),
            toe_color: hex_rgb(0x5C525A),
            paw_pad_rgb: hex_rgb(0x66545E),
            ear_outer: hex_rgb(0x6D7686),
            tail_tip: hex_rgb(0x5E6777),
            flags_a: [0.0, 0.55, 0.35, 0.0],
            flags_b: [0.0, 0.0, 0.78, 0.0],
            flags_c: [0.45, 0.0, 0.0, 0.35],
            plush: [0.72, 0.85, 0.52],
            plume_tail: false,
            eye_top: hex_rgb(0xC66E12),
            eye_bottom: hex_rgb(0xF9BA3E),
            right_eye_top: hex_rgb(0xC66E12),
            right_eye_bottom: hex_rgb(0xF9BA3E),
            pupil_col: hex_rgb(0x14110D),
            lid_col: hex_rgb(0x3D4350),
            eye_style: [1.0, 2.0, 0.32, 0.0],
            eyeliner_amt: 0.72,
            nose_rgb: Some(hex_rgb(0x64545D)),
            mouth_rgb: Some(hex_rgb(0x404552)),
            eyebrow_rgb: hex_rgb(0x485060),
            eyebrow_alpha: 0.78,
            whisker_rgb: hex_rgb(0xDCE1EB),
            whisker_alpha: 0.58,
            blush_rgb: hex_rgb(0xE894A8),
            base_blush_alpha: 0.08,
        },
    }
}

/// Evaluate deterministic diagonal metallic glint sweep coordinate (`u_glint`) across the 3D fish
/// name tag plaque from monotonic `elapsed_secs` and pendulum `tag_swing_angle`.
pub fn evaluate_fish_tag_glint(elapsed_secs: f32, tag_swing_angle: f32) -> f32 {
    let t = if elapsed_secs.is_finite() && elapsed_secs >= 0.0 {
        elapsed_secs
    } else {
        0.0
    };
    let swing = if tag_swing_angle.is_finite() {
        tag_swing_angle.clamp(-0.48, 0.48)
    } else {
        0.0
    };
    // Calm periodic diagonal sheen every ~4.0s plus live specular reflection when swinging
    let cycle = (t * 0.25).rem_euclid(1.0);
    if cycle < 0.36 {
        let u = cycle / 0.36;
        lerp(-0.35, 1.65, u) + swing * 0.45
    } else if swing.abs() > 0.025 {
        (0.62 + swing * 1.45).clamp(-0.25, 1.55)
    } else {
        -1.40
    }
}

/// Evaluate the volumetric `PlushShells` normal-extrusion fluff mask (`0.0..=1.35`) at body-local
/// rest position `rest`, clearing the central facial features (eyes, eyebrows, blush, nose, mouth,
/// and `blep` tongue) to `0.0` so facial details stay razor-sharp.
pub fn evaluate_body_plush_fluff_mask(rest: [f32; 3]) -> f32 {
    let hp = [rest[0] / 0.62, (rest[1] - HEAD_CY) / 0.44, rest[2] / 0.50];
    let h_zone = smoothstep(1.20, 1.38, rest[1]);
    let face_dist = ((hp[0] / 0.78).powi(2) + ((hp[1] - 0.14) / 0.74).powi(2)).sqrt();
    let face_clear =
        (1.0 - smoothstep(0.84, 1.08, face_dist)) * smoothstep(0.18, 0.50, hp[2]) * h_zone;
    let cheek_boost = (1.0 - smoothstep(0.15, 0.68, (hp[1] + 0.20).abs()))
        * smoothstep(0.58, 0.95, hp[0].abs())
        * h_zone;
    let belly_boost = (1.0 - h_zone) * smoothstep(0.05, 0.24, rest[1]) * 0.26;
    let base_clean = smoothstep(0.015, 0.095, rest[1]);
    let raw = lerp(1.0 + belly_boost, 0.94 + cheek_boost * 0.40, h_zone);
    (raw * (1.0 - face_clear) * base_clean).clamp(0.0, 1.35)
}

/// Evaluate the volumetric `PlushShells` normal-extrusion fluff mask (`0.0..=0.85`) at ear-local
/// rest position `rest`, keeping the inner ear pinna scoop clear while fluffing the outer ear rim.
pub fn evaluate_ear_plush_fluff_mask(rest: [f32; 3]) -> f32 {
    let inner_clear = (1.0 - smoothstep(0.05, 0.13, rest[0].abs()))
        * smoothstep(0.03, 0.09, rest[1])
        * (1.0 - smoothstep(0.24, 0.29, rest[1]))
        * smoothstep(0.0, 0.04, rest[2]);
    let root_clean = smoothstep(-0.04, 0.05, rest[1]);
    (0.68 * (1.0 - inner_clear * 0.92) * root_clean).clamp(0.0, 0.85)
}

/// Resolve the metallic / enamel `StudioMaterial3d` for a collar-hung fish name tag.
pub fn resolve_name_tag_material_3d(mat: NameTagMaterial) -> StudioMaterial3d {
    match mat {
        NameTagMaterial::Silver => StudioMaterial3d {
            base_rgb: hex_rgb(0xDCE3EE),
            rim_rgb: hex_rgb(0xFFFFFF),
            params: [0.58, 36.0, 0.34],
        },
        NameTagMaterial::Gold => StudioMaterial3d {
            base_rgb: hex_rgb(0xEFC248),
            rim_rgb: hex_rgb(0xFFF3C4),
            params: [0.64, 38.0, 0.36],
        },
        NameTagMaterial::Rose => StudioMaterial3d {
            base_rgb: hex_rgb(0xE5A19C),
            rim_rgb: hex_rgb(0xFFE4E0),
            params: [0.56, 34.0, 0.34],
        },
        NameTagMaterial::Cobalt => StudioMaterial3d {
            base_rgb: hex_rgb(0x3A6ED0),
            rim_rgb: hex_rgb(0xA8CCFF),
            params: [0.42, 28.0, 0.30],
        },
        NameTagMaterial::Obsidian => StudioMaterial3d {
            base_rgb: hex_rgb(0x282C36),
            rim_rgb: hex_rgb(0x8894AC),
            params: [0.48, 32.0, 0.32],
        },
        NameTagMaterial::Cream => StudioMaterial3d {
            base_rgb: hex_rgb(0xF5EEE0),
            rim_rgb: hex_rgb(0xFFFFFF),
            params: [0.28, 24.0, 0.24],
        },
        NameTagMaterial::Crimson => StudioMaterial3d {
            base_rgb: hex_rgb(0xC9383E),
            rim_rgb: hex_rgb(0xFFB0B4),
            params: [0.42, 28.0, 0.30],
        },
    }
}

/// Evaluate centripetal Catmull-Rom 2D spline `(r, y)` across an arbitrary slice of control points.
fn sample_catmull_rom_2d(ctrl: &[(f32, f32)], samples: usize) -> Vec<(f32, f32)> {
    let n = ctrl.len();
    if n == 0 || samples == 0 {
        return Vec::new();
    }
    if n == 1 {
        return vec![ctrl[0]; samples];
    }

    let segs = n - 1;
    let mut out = Vec::with_capacity(samples);
    for i in 0..samples {
        let u = if samples <= 1 {
            0.0
        } else {
            (i as f32) / ((samples - 1) as f32)
        };
        let scaled = (u * (segs as f32)).clamp(0.0, segs as f32);
        let seg = (scaled.floor() as usize).min(segs - 1);
        let t = scaled - (seg as f32);

        let p0 = ctrl[seg.saturating_sub(1)];
        let p1 = ctrl[seg];
        let p2 = ctrl[(seg + 1).min(n - 1)];
        let p3 = ctrl[(seg + 2).min(n - 1)];

        let pt = catmull_rom_2d_segment(p0, p1, p2, p3, t);
        out.push((pt.0.max(0.0), pt.1));
    }
    out[0] = ctrl[0];
    out[samples - 1] = ctrl[n - 1];
    out
}

fn catmull_rom_2d_segment(
    p0: (f32, f32),
    p1: (f32, f32),
    p2: (f32, f32),
    p3: (f32, f32),
    t: f32,
) -> (f32, f32) {
    let d01 = ((p1.0 - p0.0).hypot(p1.1 - p0.1)).sqrt().max(1e-3);
    let d12 = ((p2.0 - p1.0).hypot(p2.1 - p1.1)).sqrt().max(1e-3);
    let d23 = ((p3.0 - p2.0).hypot(p3.1 - p2.1)).sqrt().max(1e-3);

    let t0 = 0.0;
    let t1 = t0 + d01;
    let t2 = t1 + d12;
    let t3 = t2 + d23;
    let tau = lerp(t1, t2, t.clamp(0.0, 1.0));

    let lerp_pt = |a: (f32, f32), b: (f32, f32), ta: f32, tb: f32| -> (f32, f32) {
        let w = ((tau - ta) / (tb - ta).max(1e-5)).clamp(0.0, 1.0);
        (lerp(a.0, b.0, w), lerp(a.1, b.1, w))
    };

    let a1 = lerp_pt(p0, p1, t0, t1);
    let a2 = lerp_pt(p1, p2, t1, t2);
    let a3 = lerp_pt(p2, p3, t2, t3);
    let b1 = lerp_pt(a1, a2, t0, t2);
    let b2 = lerp_pt(a2, a3, t1, t3);
    lerp_pt(b1, b2, t1, t2)
}

/// Evaluate centripetal Catmull-Rom 3D spline across 3D control points.
pub fn sample_catmull_rom_3d(ctrl: &[[f32; 3]], samples: usize) -> Vec<[f32; 3]> {
    let n = ctrl.len();
    if n == 0 || samples == 0 {
        return Vec::new();
    }
    if n == 1 {
        return vec![ctrl[0]; samples];
    }

    let segs = n - 1;
    let mut out = Vec::with_capacity(samples);
    for i in 0..samples {
        let u = if samples <= 1 {
            0.0
        } else {
            (i as f32) / ((samples - 1) as f32)
        };
        let scaled = (u * (segs as f32)).clamp(0.0, segs as f32);
        let seg = (scaled.floor() as usize).min(segs - 1);
        let t = scaled - (seg as f32);

        let p0 = ctrl[seg.saturating_sub(1)];
        let p1 = ctrl[seg];
        let p2 = ctrl[(seg + 1).min(n - 1)];
        let p3 = ctrl[(seg + 2).min(n - 1)];
        out.push(catmull_rom_3d_segment(p0, p1, p2, p3, t));
    }
    out[0] = ctrl[0];
    out[samples - 1] = ctrl[n - 1];
    out
}

fn catmull_rom_3d_segment(
    p0: [f32; 3],
    p1: [f32; 3],
    p2: [f32; 3],
    p3: [f32; 3],
    t: f32,
) -> [f32; 3] {
    let d01 = length3(sub3(p1, p0)).sqrt().max(1e-3);
    let d12 = length3(sub3(p2, p1)).sqrt().max(1e-3);
    let d23 = length3(sub3(p3, p2)).sqrt().max(1e-3);

    let t0 = 0.0;
    let t1 = t0 + d01;
    let t2 = t1 + d12;
    let t3 = t2 + d23;
    let tau = lerp(t1, t2, t.clamp(0.0, 1.0));

    let lp = |a: [f32; 3], b: [f32; 3], ta: f32, tb: f32| -> [f32; 3] {
        let w = ((tau - ta) / (tb - ta).max(1e-5)).clamp(0.0, 1.0);
        lerp3(a, b, w)
    };

    let a1 = lp(p0, p1, t0, t1);
    let a2 = lp(p1, p2, t1, t2);
    let a3 = lp(p2, p3, t2, t3);
    let b1 = lp(a1, a2, t0, t2);
    let b2 = lp(a2, a3, t1, t3);
    lp(b1, b2, t1, t2)
}

#[inline]
fn cubic_bezier_3d(p0: [f32; 3], p1: [f32; 3], p2: [f32; 3], p3: [f32; 3], t: f32) -> [f32; 3] {
    let u = 1.0 - t;
    let uu = u * u;
    let tt = t * t;
    let w0 = uu * u;
    let w1 = 3.0 * uu * t;
    let w2 = 3.0 * u * tt;
    let w3 = tt * t;
    [
        w0 * p0[0] + w1 * p1[0] + w2 * p2[0] + w3 * p3[0],
        w0 * p0[1] + w1 * p1[1] + w2 * p2[1] + w3 * p3[1],
        w0 * p0[2] + w1 * p1[2] + w2 * p2[2] + w3 * p3[2],
    ]
}

/// Exact pear-shaped Lathe horizontal radius `r(y)` at body-local height `y in [0.0, BODY_H]`.
pub fn pear_radius_at_y(y: f32) -> f32 {
    let cy = y.clamp(0.0, BODY_H);
    let samples = sample_catmull_rom_2d(&PEAR_PROFILE_CTRL, 96);
    for pair in samples.windows(2) {
        let a = pair[0];
        let b = pair[1];
        if (cy >= a.1 && cy <= b.1) || (cy <= a.1 && cy >= b.1) {
            let span = b.1 - a.1;
            let t = if span.abs() > 1e-6 {
                ((cy - a.1) / span).clamp(0.0, 1.0)
            } else {
                0.0
            };
            return lerp(a.0, b.0, t);
        }
    }
    0.0
}

/// Exact front-face `+Z` surface depth on the Lathe head at `headMount`-local `(lx, ly)`.
pub fn pear_surface_z(lx: f32, ly: f32) -> f32 {
    let body_y = (HEAD_CY + ly).clamp(0.02, BODY_H - 0.01);
    let r = pear_radius_at_y(body_y).max(0.05);
    let ux = (lx / r).clamp(-0.985, 0.985);
    r * Z_SCALE * (1.0 - ux * ux).max(0.0).sqrt()
}

#[inline]
fn spine_weight_at_y(y: f32) -> f32 {
    smoothstep(0.14, 1.75, y).powf(1.45)
}

/// Minimum reach floor during an active `PAW_STRIKE_DURATION_SECS` tap impulse so the 3D paw
/// swiftly advances over the target keycap during `举手` (`p < 0.34`) and lands at `1.0`
/// right on impact (`按键`, `p >= 0.34`).
#[inline]
fn active_strike_reach(strike_remaining: f32) -> f32 {
    if strike_remaining > 0.0 {
        let p = (1.0 - strike_remaining).clamp(0.0, 1.0);
        let u = (p / 0.34).clamp(0.0, 1.0);
        let smooth = u * u * (3.0 - 2.0 * u);
        0.68 + 0.32 * smooth
    } else {
        0.0
    }
}

/// CPU mirror of the GPU `PART_BODY` vertex deformation so shoulders, collar, and `CatAnchors3d`
/// track the deformed Lathe torso & head with sub-micrometer precision.
pub fn deform_body_point_local(
    pos: [f32; 3],
    u_bend: [f32; 4],
    u_head_rot: [f32; 3],
    u_torso_extra: [f32; 3],
) -> [f32; 3] {
    let (x0, y0, z0) = (pos[0], pos[1], pos[2]);
    let head_w = smoothstep(1.14, 1.44, y0);
    let w = lerp(spine_weight_at_y(y0), W_HEAD_SPINE, head_w);
    let sw = smoothstep(0.18, BODY_H, y0);
    let head_sink_y = HEAD_CY * (1.0 - u_bend[2] * S_HEAD_SINK);
    let swell = 1.0 + u_bend[3] * (1.0 - smoothstep(0.65, 1.30, y0)) * smoothstep(0.0, 0.25, y0);

    let mut p_def = [x0 * swell, y0, z0 * swell];

    let torso_t = ((1.14 - y0) / 1.14).clamp(0.0, 1.0);
    if torso_t > 0.0001 {
        let rump_w = smoothstep(0.0, 1.0, torso_t);
        let compact_w = smoothstep(0.0, 0.42, torso_t);
        let slim_mul = 1.0 - u_torso_extra[2] * compact_w;
        p_def[0] *= slim_mul;
        p_def[2] *= slim_mul + u_torso_extra[1] * rump_w;
        p_def[1] -= u_torso_extra[0] * rump_w;
    }

    if head_w > 0.001 {
        let rot = mat3_rotation_yxz(
            u_head_rot[0] * head_w,
            u_head_rot[1] * head_w,
            u_head_rot[2] * head_w,
        );
        let rel = [p_def[0], p_def[1] - HEAD_CY, p_def[2]];
        let r_rel = mat3_mul_vec3(rot, rel);
        p_def = [r_rel[0], r_rel[1] + HEAD_CY, r_rel[2]];
    }

    let torso_y = p_def[1] * (1.0 - u_bend[2] * sw);
    let head_rigid_y = p_def[1] - HEAD_CY + head_sink_y;
    [
        p_def[0] + u_bend[0] * w,
        lerp(torso_y, head_rigid_y, head_w),
        p_def[2] + u_bend[1] * w,
    ]
}

fn compute_pose_deform_channels(
    pose: &CatPose,
    base_x: f32,
) -> ([f32; 16], [f32; 4], [f32; 3], [f32; 3], CatAnchors3d) {
    let scruff = pose.scruff_amount.clamp(0.0, 1.12);
    let scruff_clamped = scruff.clamp(0.0, 1.0);
    let sleep = pose.sleep_amount.clamp(0.0, 1.0);

    let scoot_x = pose.spine_lean * 0.075;
    let scruff_lift_y = scruff_clamped * 0.16;
    let breath_bob_y = pose.breath_wave * 0.008 * (1.0 - scruff_clamped);
    let scruff_roll = (-pose.scruff_swing * 0.13 * scruff_clamped).clamp(-0.28, 0.28);

    let cat_root = mat4_trs_yxz(
        [base_x + scoot_x, scruff_lift_y + breath_bob_y, 0.0],
        0.0,
        0.0,
        scruff_roll,
        [1.0, 1.0, 1.0],
    );

    let bend_x = pose.spine_lean * 0.25
        + pose.typing_sway * 0.065
        + pose.scruff_swing * scruff_clamped * 0.075;
    let bend_z =
        (pose.hunch * 0.095 + sleep * 0.075 - pose.chin_lift * 0.055 - pose.yawn_amount * 0.045)
            * (1.0 - scruff_clamped * 0.70);
    let squash_sink = (pose.squash * 0.055 + sleep * 0.085 + pose.typing_sway.abs() * 0.014
        - scruff_clamped * 0.065)
        .clamp(-0.14, 0.22);
    let belly_swell = (pose.belly_swell - 1.0) + pose.squash * 0.042;
    let u_bend = [bend_x, bend_z, squash_sink, belly_swell];

    let head_pitch =
        (-0.04 + pose.face_turn_y * 0.16 - pose.chin_lift * 0.20 - pose.yawn_amount * 0.14
            + sleep * 0.18
            + pose.hunch * 0.06)
            .clamp(-0.38, 0.36);
    let head_yaw = (pose.face_turn_x * 0.30).clamp(-0.38, 0.38);
    let head_roll = (-pose.head_tilt * 0.85).clamp(-0.45, 0.45);
    let u_head_rot = [head_pitch, head_yaw, head_roll];

    let scruff_stretch_y = scruff_clamped * 0.14;
    let sleep_loaf_z = sleep * 0.07;
    let scruff_slim = scruff_clamped * 0.09;
    let u_torso_extra = [scruff_stretch_y, sleep_loaf_z, scruff_slim];

    let head_pivot_local = [
        bend_x * W_HEAD_SPINE,
        HEAD_CY * (1.0 - squash_sink * S_HEAD_SINK),
        bend_z * W_HEAD_SPINE,
    ];
    let head_mount_local =
        mat4_trs_yxz(head_pivot_local, head_pitch, head_yaw, head_roll, [1.0; 3]);
    let head_mount = mat4_mul(cat_root, head_mount_local);

    let head_top = mat4_mul(head_mount, mat4_translation([0.0, BODY_H - HEAD_CY, 0.0]));
    let face_z = pear_surface_z(0.0, 0.095) + 0.026;
    let face = mat4_mul(head_mount, mat4_translation([0.0, 0.095, face_z]));

    let collar_center_local =
        deform_body_point_local([0.0, COLLAR_Y, 0.0], u_bend, u_head_rot, u_torso_extra);
    let collar_tilt_x = (bend_z * 0.52).clamp(-0.18, 0.18);
    let collar_tilt_z = (-bend_x * 0.52).clamp(-0.18, 0.18);
    let collar_swell = 1.0
        + belly_swell * (1.0 - smoothstep(0.65, 1.30, COLLAR_Y)) * smoothstep(0.0, 0.25, COLLAR_Y);
    let collar_local = mat4_trs_yxz(
        collar_center_local,
        collar_tilt_x,
        0.0,
        collar_tilt_z,
        [collar_swell, 1.0, collar_swell],
    );
    let collar_world = mat4_mul(cat_root, collar_local);
    let neck_front_z = pear_radius_at_y(COLLAR_Y) * Z_SCALE + 0.036;
    let neck = mat4_mul(collar_world, mat4_translation([0.0, 0.0, neck_front_z]));

    let anchors = CatAnchors3d {
        cat_root,
        head_mount,
        head_top,
        face,
        neck,
    };
    (collar_world, u_bend, u_head_rot, u_torso_extra, anchors)
}

/// Compute deterministic **Wardrobe Loadout** 4x4 anchor matrices (`head_top`, `face`, `neck`)
/// directly from [`CatPose`] (using canonical host `MAIN_CAT_WORLD_X`).
pub fn cat_anchors_from_pose(pose: &CatPose) -> CatAnchors3d {
    compute_pose_deform_channels(pose, MAIN_CAT_WORLD_X).4
}

/// Compute deterministic **Wardrobe Loadout** 4x4 anchor matrices (`head_top`, `face`, `neck`)
/// for either `RenderScene::Main` or `RenderScene::Guest`.
pub fn cat_anchors_for_scene(scene: &RenderScene) -> CatAnchors3d {
    match scene {
        RenderScene::Main(main) => {
            compute_pose_deform_channels(&main.pet.pose(), MAIN_CAT_WORLD_X).4
        }
        RenderScene::Guest(guest_scene) => {
            compute_pose_deform_channels(&guest_scene.guest.pose(), GUEST_CAT_WORLD_X).4
        }
    }
}

/// Evaluate all 3D matrices, breed shader uniforms, BongoCat paw strike coordinates, multi-mode
/// 6-point tail spline, analytical eye expressions, and fish pendulum name tag swing for `scene`.
pub fn evaluate_cat_frame_3d(scene: &RenderScene, aspect: f32) -> EvaluatedCatFrame3d {
    let (view, proj, view_proj) = build_camera_view_proj(aspect);
    let opacity = scene_effective_opacity(scene);

    let (
        breed_id,
        pose,
        base_x,
        show_desk,
        collar_color,
        has_fish_tag,
        name_tag_mat,
        plush_fur_enabled,
        active_loadout,
        left_kb_world_base,
        right_kb_world_base,
        pointer_world_base,
        tail_kb_world_base,
        mouse_held,
        guest_pure_tap,
        guest_paw_override,
    ) = match scene {
        RenderScene::Main(main) => {
            let p = main.pet.pose();
            let orient = main.keyboard_orientation;
            let l_kb = main
                .pet
                .active_key_for_paw(PawSide::Left)
                .map(|k| keycap_world_target_3d(resolve_65_key_spec(k), orient, false))
                .unwrap_or_else(|| keyboard_uv_world_target_3d(0.28, 0.48));
            let r_kb = main
                .pet
                .active_key_for_paw(PawSide::Right)
                .map(|k| keycap_world_target_3d(resolve_65_key_spec(k), orient, false))
                .unwrap_or_else(|| keyboard_uv_world_target_3d(0.72, 0.48));
            let ptr_w =
                pointer_world_target_3d(main.trackpad_enabled, orient, main.pet.cursor_position);
            let tail_kb = main
                .pet
                .active_tail_key()
                .map(|k| keycap_world_target_3d(resolve_65_key_spec(k), orient, true))
                .unwrap_or_else(|| {
                    keyboard_uv_world_target_3d(p.tail_key_target_u, p.tail_key_target_v)
                });
            let has_tag = main
                .name_tag
                .as_deref()
                .is_some_and(|t| !t.trim().is_empty());
            (
                main.pet.breed.as_str(),
                p,
                MAIN_CAT_WORLD_X,
                !main.desk_peripherals_hidden,
                main.collar_color,
                has_tag,
                main.name_tag_material,
                main.plush_fur_3d,
                &main.wardrobe.active_accessories,
                l_kb,
                r_kb,
                ptr_w,
                tail_kb,
                main.pet.rig.is_mouse_button_held(),
                None,
                None,
            )
        }
        RenderScene::Guest(guest_scene) => {
            let g = &guest_scene.guest;
            let p = g.pose();
            let orient = guest_scene.keyboard_orientation;
            let pure_tap = if g.prop == CompanionProp::Pure && g.show_guest_typing {
                g.active_pure_paw_tap()
            } else {
                None
            };
            let g_paws = guest_prop_paw_targets_3d(g, orient);
            let has_tag = guest_scene
                .name_tag
                .as_deref()
                .is_some_and(|t| !t.trim().is_empty());
            (
                g.breed.as_str(),
                p,
                GUEST_CAT_WORLD_X,
                g.prop == CompanionProp::Keyboard,
                g.collar_color,
                has_tag,
                guest_scene.name_tag_material,
                guest_scene.plush_fur_3d,
                &guest_scene.wardrobe.active_accessories,
                keyboard_uv_world_target_3d_at(GUEST_KEYBOARD_CENTER_X, 0.30, 0.48),
                keyboard_uv_world_target_3d_at(GUEST_KEYBOARD_CENTER_X, 0.70, 0.48),
                [GUEST_CAT_WORLD_X - 1.16, 0.10, 1.06],
                keyboard_uv_world_target_3d_at(
                    GUEST_KEYBOARD_CENTER_X,
                    p.tail_key_target_u,
                    p.tail_key_target_v,
                ),
                false,
                pure_tap,
                g_paws,
            )
        }
    };

    let mut breed_style = resolve_breed_3d_style(breed_id);
    let canonical_breed = canonical_breed_id(breed_id);
    let plush_shells_active = plush_fur_enabled && is_fluffy_plush_breed(breed_id);
    if !plush_fur_enabled {
        breed_style.plush = [0.0, 0.0, 0.0];
    }
    let (plush_shell_amount, plush_shell_scale, plush_shell_draw_calls) = if plush_shells_active {
        match canonical_breed {
            "gray" => (0.82, 1.00, 10),
            "ragdoll" => (0.64, 0.92, 10),
            "white" => (0.56, 0.84, 10),
            _ => (0.0, 0.0, 0),
        }
    } else {
        (0.0, 0.0, 0)
    };
    let (collar_model, u_bend, u_head_rot, u_torso_extra, anchors) =
        compute_pose_deform_channels(&pose, base_x);

    let scruff_clamped = pose.scruff_amount.clamp(0.0, 1.0);
    let sleep = pose.sleep_amount.clamp(0.0, 1.0);

    // 1. Left & right rounded Lathe ears on `head_mount` (`ear_perk`, `ear_twitch_left`/`right`,
    //    and pose-level dynamic `ear_tuck` beneath full-crown hats & `headset`)
    let ear_tuck = ear_tuck_profile_for_loadout(active_loadout);
    let tuck_t = ear_tuck.amount;
    let raw_perk = if pose.ear_perk.is_finite() {
        pose.ear_perk.clamp(-1.1, 1.25)
    } else {
        0.0
    };
    let perk = if raw_perk > 0.0 {
        raw_perk * (1.0 - 0.78 * tuck_t)
    } else {
        raw_perk
    };
    let build_ear_model = |side: f32, raw_twitch: f32| -> [f32; 16] {
        let twitch = if raw_twitch.is_finite() {
            raw_twitch.clamp(-1.2, 1.2)
        } else {
            0.0
        };
        let base_roll = -side * 0.08 + side * ear_tuck.inward_rad;
        let perk_roll = if perk >= 0.0 {
            side * perk * 0.09
        } else {
            // Startled / angry airplane ears flare outward & flatten slightly
            side * perk * 0.34 * (1.0 - 0.45 * tuck_t)
        };
        let twitch_roll = -side * twitch * 0.24 * (1.0 - 0.30 * tuck_t);
        let pitch = -0.05 + ear_tuck.downward_rad - perk.min(0.0) * 0.14 + twitch * 0.08;
        let yaw = -side * (0.04 + 0.08 * tuck_t);
        let sy = ((1.03 + perk * 0.05) * ear_tuck.scale_y).clamp(0.62, 1.14);
        let ear_pos = [
            side * (0.295 - 0.015 * tuck_t),
            0.255 - 0.055 * tuck_t,
            -0.015 + 0.068 * tuck_t,
        ];
        let ear_local = mat4_trs_yxz(
            ear_pos,
            pitch,
            yaw,
            base_roll + perk_roll + twitch_roll,
            [1.0, sy, 1.0],
        );
        mat4_mul(anchors.head_mount, ear_local)
    };
    let ear_left_model = build_ear_model(-1.0, pose.ear_twitch_left);
    let ear_right_model = build_ear_model(1.0, pose.ear_twitch_right);

    // 2. Forelimbs, BongoCat 3-phase vertical strike, mouse tracking, loaf tuck & scruff dangle
    let dangle = pose.paws_dangling.clamp(0.0, 1.0);
    let swing = pose.scruff_swing.clamp(-2.2, 2.2);

    let eval_forepaw = |side: f32| -> ([f32; 3], [f32; 3], [f32; 16]) {
        let is_left = side < 0.0;
        let kb_reach = if show_desk {
            if is_left {
                pose.left_paw_reach
                    .clamp(0.0, 1.0)
                    .max(active_strike_reach(pose.left_paw_strike))
                    .max(pose.left_paw_contact.clamp(0.0, 1.0))
            } else {
                pose.right_paw_reach
                    .clamp(0.0, 1.0)
                    .max(active_strike_reach(pose.right_paw_strike))
                    .max(pose.right_paw_contact.clamp(0.0, 1.0))
            }
        } else {
            0.0
        };
        let mouse_reach = if show_desk && is_left {
            pose.mouse_paw_reach
                .clamp(0.0, 1.0)
                .max(pose.mouse_click_impulse * 0.72)
        } else {
            0.0
        };
        let guest_prop_reach = guest_paw_override.map_or(0.0, |(_, _, r)| r);
        let active_reach =
            kb_reach.max(mouse_reach).max(guest_prop_reach) * (1.0 - dangle) * (1.0 - sleep);

        // Ribcage shoulder slides slightly outward & forward when reaching across keyboard/mouse
        let shoulder_body = deform_body_point_local(
            [
                side * (0.34 + 0.06 * active_reach),
                0.84 - sleep * 0.12 - dangle * 0.06,
                0.36 + 0.04 * active_reach,
            ],
            u_bend,
            u_head_rot,
            u_torso_extra,
        );
        let shoulder_world = mat4_transform_point3(anchors.cat_root, shoulder_body);

        // Low desk-edge resting `tuckHome` right behind keyboard top bezel (`t ≈ 0.93`)
        let mut tuck_body = if show_desk {
            [
                side * (0.25 - sleep * 0.03),
                0.125 - sleep * 0.035,
                0.62 - sleep * 0.07,
            ]
        } else {
            [
                side * (0.22 - sleep * 0.02),
                0.145 - sleep * 0.045,
                0.55 - sleep * 0.06,
            ]
        };
        if !show_desk {
            // Subtle click / guest-pure paw tap even in peripheral-free `pure` mode
            let pure_pulse = if is_left {
                let g_tap = guest_pure_tap
                    .filter(|(p, _)| *p == PawSide::Left)
                    .map_or(0.0, |(_, a)| a);
                (pose.mouse_click_impulse * 0.8).max(g_tap)
            } else {
                guest_pure_tap
                    .filter(|(p, _)| *p == PawSide::Right)
                    .map_or(0.0, |(_, a)| a)
            };
            tuck_body[1] -= pure_pulse * 0.038;
            tuck_body[2] += pure_pulse * 0.025;
        }
        let tuck_world = mat4_transform_point3(
            anchors.cat_root,
            deform_body_point_local(tuck_body, u_bend, u_head_rot, u_torso_extra),
        );

        // Exact 3D keycap world target + BongoCat 3-phase vertical `lift` / `contact` strike arc
        let (lift, contact) = if is_left {
            (pose.left_paw_lift, pose.left_paw_contact)
        } else {
            (pose.right_paw_lift, pose.right_paw_contact)
        };
        let mut kb_target = if is_left {
            left_kb_world_base
        } else {
            right_kb_world_base
        };
        kb_target[1] += lift * 0.215 - contact * 0.028;

        // Exact viewer-left 3D Magic Trackpad / wireless mouse target
        let click_press = pose.mouse_click_impulse * 0.038 + if mouse_held { 0.018 } else { 0.0 };
        let mut mouse_target = pointer_world_base;
        mouse_target[1] -= click_press;

        let active_target = if let Some((gl_world, gr_world, _)) = guest_paw_override {
            if is_left {
                gl_world
            } else {
                gr_world
            }
        } else if is_left && (kb_reach + mouse_reach) > 1e-4 {
            let m_w = if mouse_reach >= kb_reach {
                mouse_reach
            } else {
                mouse_reach * (1.0 - kb_reach)
            };
            lerp3(kb_target, mouse_target, m_w.clamp(0.0, 1.0))
        } else {
            kb_target
        };

        let mut hand_world = lerp3(tuck_world, active_target, active_reach.clamp(0.0, 1.0));

        // Scruff-drag pendulum dangle
        if dangle > 0.005 {
            let dangle_local = [
                side * 0.26 + swing * 0.14,
                -0.06 - dangle * 0.05,
                0.38 - swing.abs() * 0.02,
            ];
            let dangle_world = mat4_transform_point3(anchors.cat_root, dangle_local);
            hand_world = lerp3(hand_world, dangle_world, dangle);
        }

        // Tactile paw squash on firm keystroke contact / mouse click
        let press_squash = (contact * kb_reach).max(if is_left {
            pose.mouse_click_impulse * mouse_reach
        } else {
            0.0
        });
        let paw_sx = 0.185 * (1.0 + 0.07 * press_squash);
        let paw_sy = 0.112 * (1.0 - 0.12 * press_squash + 0.08 * dangle);
        let paw_sz = 0.195 * (1.0 + 0.06 * press_squash);
        let paw_pitch = 0.12 * active_reach + 0.48 * dangle - lift * active_reach * 0.16;
        let paw_yaw = ((hand_world[0] - shoulder_world[0]) * 0.28).clamp(-0.35, 0.35);
        let paw_roll = -swing * 0.14 * dangle;
        let paw_model = mat4_trs_yxz(
            hand_world,
            paw_pitch,
            paw_yaw,
            paw_roll,
            [paw_sx, paw_sy, paw_sz],
        );

        (shoulder_world, hand_world, paw_model)
    };

    let (shoulder_left_world, forepaw_left_world, forepaw_left_model) = eval_forepaw(-1.0);
    let (shoulder_right_world, forepaw_right_world, forepaw_right_model) = eval_forepaw(1.0);

    // 3. Grounded plush hind paws peeking beside lower pear thighs (drooping softly when scruffed)
    let eval_hindpaw = |side: f32| -> [f32; 16] {
        let hp_local = [
            side * (0.56 - sleep * 0.04) + swing * dangle * 0.11,
            0.065 - dangle * 0.14 - sleep * 0.015,
            0.34 - dangle * 0.06,
        ];
        let hp_mat_local = mat4_trs_yxz(
            hp_local,
            0.38 * dangle,
            side * 0.24,
            -swing * 0.12 * dangle,
            [0.185, 0.110, 0.168],
        );
        mat4_mul(anchors.cat_root, hp_mat_local)
    };
    let hindpaw_left_model = eval_hindpaw(-1.0);
    let hindpaw_right_model = eval_hindpaw(1.0);

    // 4. Multi-mode 6-control-point 3D tail (resting sway, sleepy curl, startled yowl bristle,
    //    scruff dangle, and 5-point swan-neck / hip-wrap 3rd-hand `tail_key_reach` keyboard tap!)
    let rest_tail: [[f32; 3]; 6] = if breed_style.plume_tail {
        [
            [0.48, 0.18, -0.14],
            [0.75, 0.15, -0.15],
            [1.00, 0.20, -0.13],
            [1.18, 0.34, -0.10],
            [1.29, 0.52, -0.07],
            [1.31, 0.69, -0.05],
        ]
    } else {
        [
            [0.52, 0.22, -0.14],
            [0.80, 0.16, -0.17],
            [1.06, 0.24, -0.19],
            [1.22, 0.42, -0.17],
            [1.32, 0.56, -0.15],
            [1.42, 0.63, -0.13],
        ]
    };
    let sleep_tail: [[f32; 3]; 6] = [
        [0.52, 0.11, -0.14],
        [0.92, 0.09, 0.02],
        [1.08, 0.09, 0.28],
        [0.98, 0.09, 0.54],
        [0.78, 0.09, 0.68],
        [0.54, 0.09, 0.72],
    ];
    let yowl_tail: [[f32; 3]; 6] = [
        [0.50, 0.26, -0.15],
        [0.72, 0.54, -0.22],
        [0.88, 0.88, -0.25],
        [0.94, 1.18, -0.23],
        [0.86, 1.40, -0.18],
        [0.74, 1.50, -0.12],
    ];
    let scruff_tail: [[f32; 3]; 6] = [
        [0.48, 0.14, -0.16],
        [0.64 + swing * 0.06, -0.05, -0.17],
        [0.74 + swing * 0.11, -0.24, -0.15],
        [0.76 + swing * 0.16, -0.40, -0.11],
        [0.70 + swing * 0.20, -0.52, -0.06],
        [0.62 + swing * 0.24, -0.58, 0.00],
    ];

    let sway = pose.tail_sway * (1.0 - sleep * 0.85);
    let flick = pose.tail_flick;
    let recoil = pose.tail_recoil;
    let yowl = pose.tail_yowl_amount.clamp(0.0, 1.0);

    let mut tail_ctrl_world = [[0.0_f32; 3]; 6];
    for (idx, out_pt) in tail_ctrl_world.iter_mut().enumerate() {
        let u = (idx as f32) / 5.0;
        let mut p = rest_tail[idx];
        p[0] += (sway * 0.14 + recoil * 0.16 + flick * 0.09) * u * u;
        p[1] += (sway * 0.18 + flick * 0.12 - recoil.abs() * 0.08) * u;
        p[2] += (sway * 0.08 + recoil * 0.10) * u;

        if sleep > 0.005 {
            p = lerp3(p, sleep_tail[idx], sleep);
        }
        if yowl > 0.005 {
            let mut yp = yowl_tail[idx];
            yp[0] += recoil * 0.20 * u;
            p = lerp3(p, yp, (yowl * 0.82).clamp(0.0, 1.0));
        }
        if scruff_clamped > 0.005 {
            p = lerp3(p, scruff_tail[idx], scruff_clamped);
        }
        *out_pt = mat4_transform_point3(anchors.cat_root, p);
    }

    // 5-point (6-anchor) swan-neck / hip-wrap 3rd-hand `tail_key_reach` onto target keycap!
    let tail_reach = if show_desk {
        pose.tail_key_reach.clamp(0.0, 1.0) * (1.0 - scruff_clamped) * (1.0 - sleep)
    } else {
        0.0
    };
    if tail_reach > 0.005 {
        let smooth_r = tail_reach * tail_reach * (3.0 - 2.0 * tail_reach);
        let hover_lift = (pose.tail_key_pat_impulse.clamp(0.0, 1.0) * PI).sin() * 0.14;
        let mut kb_tip = tail_kb_world_base;
        kb_tip[1] += 0.018 + hover_lift;

        let root = tail_ctrl_world[0];
        let cross_left = pose.tail_key_cross_left.clamp(0.0, 1.0);

        // Near-right keys: graceful high 5-point swan-neck arch rising above right flank & dipping onto keycap
        let swan_pts: [[f32; 3]; 6] = [
            root,
            [root[0] + 0.34, root[1] + 0.10, root[2] + 0.10],
            [
                (root[0] + 0.56).max(kb_tip[0] + 0.36),
                root[1] + 0.42 + hover_lift * 0.35,
                lerp(root[2], kb_tip[2], 0.34),
            ],
            [
                lerp(root[0] + 0.42, kb_tip[0] + 0.22, 0.55),
                root[1] + 0.52 + hover_lift * 0.65,
                lerp(root[2], kb_tip[2], 0.70),
            ],
            [
                lerp(kb_tip[0] + 0.12, kb_tip[0], 0.45),
                kb_tip[1] + 0.24 + hover_lift * 0.35,
                kb_tip[2] - 0.06,
            ],
            kb_tip,
        ];

        // Far-left keys: low smooth hip-wrap sweep gliding across front keyboard deck
        let wrap_pts: [[f32; 3]; 6] = [
            root,
            [root[0] + 0.42, root[1] - 0.04, root[2] + 0.28],
            [root[0] + 0.50, 0.18 + hover_lift * 0.25, 0.56],
            [
                lerp(root[0] + 0.36, kb_tip[0], 0.45),
                0.22 + hover_lift * 0.45,
                kb_tip[2] - 0.14,
            ],
            [
                lerp(root[0], kb_tip[0], 0.80),
                kb_tip[1] + 0.15 + hover_lift * 0.30,
                kb_tip[2] - 0.04,
            ],
            kb_tip,
        ];

        for idx in 1..6 {
            let target_pt = lerp3(swan_pts[idx], wrap_pts[idx], cross_left);
            tail_ctrl_world[idx] = lerp3(tail_ctrl_world[idx], target_pt, smooth_r);
        }
    }

    let tail_radius_scale = (if breed_style.plume_tail { 1.24 } else { 1.0 }) * (1.0 + 0.26 * yowl);

    // 5. Analytical eye expressions, gaze, dilation & blush
    let expr = pose.expression;
    let happy_amt = if matches!(expr, PetExpression::Happy | PetExpression::Love) {
        if expr == PetExpression::Happy {
            1.0
        } else {
            0.0
        }
    } else {
        0.0_f32
    }
    .max(pose.head_pet_amount * 0.95)
    .max(pose.chin_scratch_amount * 0.95);

    let boop_amt = pose.boop_sneeze_amount.clamp(0.0, 1.0);
    let angry_amt = (if expr == PetExpression::Angry {
        0.92
    } else {
        0.0_f32
    })
    .max(pose.tail_yowl_amount * 0.78);
    let squint_amt = if expr == PetExpression::Squint {
        0.85
    } else {
        0.0
    };
    let love_amt = if expr == PetExpression::Love {
        1.0
    } else {
        (pose.chin_scratch_amount * 0.45).clamp(0.0, 0.45)
    };
    let surprised_boost = if expr == PetExpression::Surprised {
        0.22
    } else {
        0.0
    };

    let blink_base = pose.eyelid_closure.clamp(0.0, 1.0);
    let blink_left = blink_base;
    let blink_right = if expr == PetExpression::Wink {
        1.0
    } else {
        blink_base
    };

    let pupil_center = [
        (pose.eye_gaze[0] * 0.28).clamp(-0.32, 0.32),
        (-pose.eye_gaze[1] * 0.24).clamp(-0.28, 0.28),
    ];
    let dil = (pose.pupil_dilation - surprised_boost).clamp(0.45, 1.35);
    let base_rx = if breed_style.eye_style[0] > 0.5 {
        0.50
    } else {
        0.42
    };
    let base_ry = if breed_style.eye_style[0] > 0.5 {
        0.64
    } else {
        0.67
    };
    let pupil_rad = [
        (base_rx * dil).clamp(0.18, 0.68),
        (base_ry * (0.86 + 0.14 * dil)).clamp(0.38, 0.78),
    ];

    let mut catchlight_style = breed_style.eye_style[1];
    if catchlight_style < 0.5
        && (expr == PetExpression::Surprised || love_amt > 0.2 || pose.head_pet_amount > 0.2)
    {
        // Black Cat pops starlight catchlights when curious / delighted!
        catchlight_style = 3.0;
    }

    let eye_expr_a_left = [blink_left, happy_amt, boop_amt, angry_amt];
    let eye_expr_a_right = [blink_right, happy_amt, boop_amt, angry_amt];
    let eye_expr_b = [
        squint_amt,
        love_amt,
        pose.dizzy_amount.clamp(0.0, 1.0),
        pose.dizzy_phase,
    ];

    let blush_boost = (happy_amt * 0.24)
        .max(love_amt * 0.34)
        .max(boop_amt * 0.22)
        .max(pose.chin_scratch_amount * 0.30);
    let blush_alpha = (breed_style.base_blush_alpha + blush_boost).clamp(0.0, 0.52);

    // 6. Closed mouth smile morph, playful `blep` tongue, pose-driven eyebrows & open yawn/yowl mouth
    let mouth_smile_amount = happy_amt.max(love_amt * 0.85).clamp(0.0, 1.0);
    let open_mouth_amount = pose
        .yawn_amount
        .max(pose.tail_yowl_amount * 0.90)
        .max(if expr == PetExpression::Surprised {
            0.38
        } else {
            0.0
        })
        .clamp(0.0, 1.0);
    let yawn_y = -0.092;
    let yawn_z = pear_surface_z(0.0, yawn_y).max(pear_surface_z(0.0, yawn_y - 0.06)) + 0.026;
    let open_scale = (0.35 + 0.65 * open_mouth_amount).clamp(0.01, 1.05);
    let open_mouth_model = mat4_mul(
        anchors.head_mount,
        mat4_trs_yxz(
            [0.0, yawn_y, yawn_z],
            0.12,
            0.0,
            0.0,
            [0.85 + 0.15 * open_mouth_amount, open_scale, 1.0],
        ),
    );

    let blep_amount = if open_mouth_amount > 0.03 {
        0.0
    } else {
        pose.blep_amount.clamp(0.0, 1.0)
    };
    let blep_y = -0.076;
    let blep_z = pear_surface_z(0.0, blep_y - 0.018) + 0.022;
    let blep_sy = (0.18 + 0.82 * blep_amount).clamp(0.01, 1.0);
    let blep_sx = (0.55 + 0.45 * blep_amount).clamp(0.01, 1.0);
    let blep_model = mat4_mul(
        anchors.head_mount,
        mat4_trs_yxz(
            [0.0, blep_y, blep_z],
            0.14,
            0.0,
            0.0,
            [blep_sx, blep_sy, 1.0],
        ),
    );

    let surprise_amt = if expr == PetExpression::Surprised {
        1.0
    } else {
        0.0_f32
    };
    let cheerful_amt = happy_amt.max(love_amt * 0.75);
    let drowsy_amt = sleep.max(squint_amt * 0.65);
    let brow_raise =
        (surprise_amt * 0.034 + cheerful_amt * 0.016 - angry_amt * 0.024 - drowsy_amt * 0.012)
            .clamp(-0.032, 0.040);
    let brow_furrow = angry_amt.clamp(0.0, 1.0);
    let brow_arc = (0.010 + surprise_amt * 0.016 + cheerful_amt * 0.012 - drowsy_amt * 0.005)
        .clamp(0.0, 0.032);

    // 7. Collar strap, metallic gold bell & collar-hung fish-shaped pendulum name tag!
    let has_explicit_collar = collar_color != CollarColor::None;
    let show_collar = has_explicit_collar || has_fish_tag;
    let show_bell = has_explicit_collar;
    let show_fish_tag = has_fish_tag;

    let collar_rgb = collar_color
        .strap_colors()
        .map(|(fill, _)| rgba_to_rgb_f32(fill))
        .unwrap_or_else(|| hex_rgb(0x4A4E5C));
    let collar_mat = StudioMaterial3d {
        base_rgb: collar_rgb,
        rim_rgb: lerp3(collar_rgb, [1.0, 1.0, 1.0], 0.35),
        params: [0.16, 18.0, 0.18],
    };

    let collar_front_z = pear_radius_at_y(COLLAR_Y) * Z_SCALE + 0.040;
    let swing_z = pose.tag_swing_angle.clamp(-0.48, 0.48);
    let chest_rest_pitch = -0.26 - sleep * 0.12 - (u_bend[3].max(0.0)) * 0.22;

    let bell_pivot = mat4_mul(
        collar_model,
        mat4_trs_yxz(
            [0.0, -0.008, collar_front_z],
            -0.14 - sleep * 0.08,
            0.0,
            swing_z * 1.12,
            [1.0, 1.0, 1.0],
        ),
    );
    let bell_model = bell_pivot;

    // Fish pendulum hangs cleanly below the bell (or directly below collar front when bell is off)
    let fish_anchor_y = if show_bell { -0.142 } else { -0.036 };
    let fish_anchor_z = collar_front_z + if show_bell { 0.014 } else { 0.006 };
    let fish_tag_model = mat4_mul(
        collar_model,
        mat4_trs_yxz(
            [0.0, fish_anchor_y, fish_anchor_z],
            chest_rest_pitch,
            0.0,
            swing_z,
            [1.0, 1.0, 1.0],
        ),
    );
    let fish_tag_mat = resolve_name_tag_material_3d(name_tag_mat);
    let fish_tag_glint = evaluate_fish_tag_glint(pose.elapsed_secs, pose.tag_swing_angle);
    let fish_tag_dark_face = fish_tag_is_dark_face(name_tag_mat);

    EvaluatedCatFrame3d {
        view,
        proj,
        view_proj,
        anchors,
        breed_style,
        opacity,
        u_bend,
        u_head_rot,
        u_torso_extra,
        ear_tuck,
        ear_left_model,
        ear_right_model,
        forepaw_left_model,
        forepaw_right_model,
        hindpaw_left_model,
        hindpaw_right_model,
        forepaw_left_world,
        forepaw_right_world,
        shoulder_left_world,
        shoulder_right_world,
        tail_ctrl_world,
        tail_radius_scale,
        pupil_center,
        pupil_rad,
        catchlight_style,
        eye_expr_a_left,
        eye_expr_a_right,
        eye_expr_b,
        blush_alpha,
        mouth_smile_amount,
        open_mouth_amount,
        open_mouth_model,
        blep_amount,
        blep_model,
        brow_raise,
        brow_furrow,
        brow_arc,
        plush_shells_active,
        plush_shell_amount,
        plush_shell_scale,
        plush_shell_draw_calls,
        show_collar,
        collar_model,
        collar_mat,
        show_bell,
        bell_model,
        show_fish_tag,
        fish_tag_model,
        fish_tag_mat,
        fish_tag_glint,
        fish_tag_dark_face,
        show_desk,
    }
}

#[inline]
fn push_cat_vertex(
    vertices: &mut Vec<f32>,
    pos: [f32; 3],
    normal: [f32; 3],
    rest: [f32; 3],
    along: f32,
    part_id: f32,
) -> u16 {
    let idx = (vertices.len() / CAT_VERTEX_FLOATS) as u16;
    let n = normalize3(normal);
    vertices.extend_from_slice(&[
        pos[0], pos[1], pos[2], n[0], n[1], n[2], rest[0], rest[1], rest[2], along, part_id,
    ]);
    idx
}

#[inline]
fn begin_range(vertices: &[f32], indices: &[u16]) -> (usize, i32) {
    (vertices.len() / CAT_VERTEX_FLOATS, indices.len() as i32)
}

#[inline]
fn end_range(start: (usize, i32), vertices: &[f32], indices: &[u16]) -> MeshRange {
    let v_now = vertices.len() / CAT_VERTEX_FLOATS;
    let i_now = indices.len() as i32;
    MeshRange {
        first_index: start.1,
        index_count: i_now - start.1,
        first_vertex: start.0,
        vertex_count: v_now - start.0,
    }
}

/// Build all static GPU-resident 3D cat meshes (pear Lathe body+head, rounded Lathe ears, curved
/// analytical eye/blush patches, nose, whiskers, open yawn/yowl mouth, unit plush forepaw & hindpaw,
/// collar torus, metallic bell, beveled 3D fish pendulum name tag, and placeholder desk slab).
pub fn build_static_cat_mesh_3d() -> StaticCatMesh3d {
    let mut vertices = Vec::with_capacity(5_600 * CAT_VERTEX_FLOATS);
    let mut indices = Vec::with_capacity(28_000);

    // 1. Unified pear-shaped Lathe head + torso (`49` profile rings x `56` radial sectors)
    let s = begin_range(&vertices, &indices);
    let pear_profile = sample_catmull_rom_2d(&PEAR_PROFILE_CTRL, 49);
    append_lathe_mesh(
        &mut vertices,
        &mut indices,
        &pear_profile,
        56,
        Z_SCALE,
        PART_BODY,
    );
    let body = end_range(s, &vertices, &indices);

    // 2. Shorter, rounder Lathe ears (`18` rings x `24` sectors, `z_scale = 0.56`)
    let ear_profile = sample_catmull_rom_2d(&EAR_PROFILE_CTRL, 18);
    let s = begin_range(&vertices, &indices);
    append_lathe_mesh(
        &mut vertices,
        &mut indices,
        &ear_profile,
        24,
        0.56,
        PART_EAR_LEFT,
    );
    let ear_left = end_range(s, &vertices, &indices);

    let s = begin_range(&vertices, &indices);
    append_lathe_mesh(
        &mut vertices,
        &mut indices,
        &ear_profile,
        24,
        0.56,
        PART_EAR_RIGHT,
    );
    let ear_right = end_range(s, &vertices, &indices);

    // 3. Curved face-conforming analytical eye patches & soft cheek blush pads
    let s = begin_range(&vertices, &indices);
    append_curved_face_patch(
        &mut vertices,
        &mut indices,
        [-0.232, 0.105],
        [0.175, 0.160],
        0.022,
        14,
    );
    let eye_left = end_range(s, &vertices, &indices);

    let s = begin_range(&vertices, &indices);
    append_curved_face_patch(
        &mut vertices,
        &mut indices,
        [0.232, 0.105],
        [0.175, 0.160],
        0.022,
        14,
    );
    let eye_right = end_range(s, &vertices, &indices);

    let s = begin_range(&vertices, &indices);
    append_curved_face_patch(
        &mut vertices,
        &mut indices,
        [-0.295, -0.048],
        [0.102, 0.058],
        0.016,
        6,
    );
    let blush_left = end_range(s, &vertices, &indices);

    let s = begin_range(&vertices, &indices);
    append_curved_face_patch(
        &mut vertices,
        &mut indices,
        [0.295, -0.048],
        [0.102, 0.058],
        0.016,
        6,
    );
    let blush_right = end_range(s, &vertices, &indices);

    // 4. Plush feline 3D nose dome
    let s = begin_range(&vertices, &indices);
    append_plush_nose(&mut vertices, &mut indices);
    let nose = end_range(s, &vertices, &indices);

    // 5. Six dainty curved cheek whiskers (3 left + 3 right)
    let s = begin_range(&vertices, &indices);
    append_cheek_whiskers(&mut vertices, &mut indices);
    let whiskers = end_range(s, &vertices, &indices);

    // 5b. Playful rounded pink 3D `blep` tongue tip
    let s = begin_range(&vertices, &indices);
    append_blep_tongue(&mut vertices, &mut indices);
    let blep_tongue = end_range(s, &vertices, &indices);

    // 6. Expressive open yawn / tail-yowl mouth cavity + nested pink tongue
    let s = begin_range(&vertices, &indices);
    append_open_mouth_cavity(&mut vertices, &mut indices);
    let yawn_cavity = end_range(s, &vertices, &indices);

    let s = begin_range(&vertices, &indices);
    append_open_mouth_tongue(&mut vertices, &mut indices);
    let yawn_tongue = end_range(s, &vertices, &indices);

    // 7. Sculpted plush forepaw unit sphere (flat-bottomed mochi paw), twin toe-crease strips,
    //    and sculpted underside paw pads (main metacarpal cushion + 3 oval toe beans)
    let s = begin_range(&vertices, &indices);
    append_plush_paw_unit(&mut vertices, &mut indices, 12, 16);
    let forepaw_unit = end_range(s, &vertices, &indices);

    let s = begin_range(&vertices, &indices);
    append_paw_toe_creases(&mut vertices, &mut indices);
    let forepaw_toes = end_range(s, &vertices, &indices);

    let s = begin_range(&vertices, &indices);
    append_underside_paw_pads(&mut vertices, &mut indices, 1.0);
    let forepaw_pads = end_range(s, &vertices, &indices);

    // 8. Grounded plush hind paw unit mesh + subtle underside toe beans
    let s = begin_range(&vertices, &indices);
    append_plush_paw_unit(&mut vertices, &mut indices, 10, 14);
    let hindpaw_unit = end_range(s, &vertices, &indices);

    let s = begin_range(&vertices, &indices);
    append_underside_paw_pads(&mut vertices, &mut indices, 0.88);
    let hindpaw_pads = end_range(s, &vertices, &indices);

    // 9. Collar strap torus + tiny metallic bell + collar-hung fish-shaped pendulum name tag
    let collar_r = pear_radius_at_y(COLLAR_Y) + 0.014;
    let s = begin_range(&vertices, &indices);
    append_elliptical_torus(
        &mut vertices,
        &mut indices,
        [0.0, 0.0, 0.0],
        collar_r,
        collar_r * Z_SCALE,
        0.030,
        28,
        8,
    );
    let collar_strap = end_range(s, &vertices, &indices);

    let bell_r = 0.062;
    let s = begin_range(&vertices, &indices);
    append_uv_sphere(
        &mut vertices,
        &mut indices,
        [0.0, -(bell_r + 0.016), 0.0],
        [bell_r, bell_r, bell_r],
        10,
        12,
    );
    let bell_body = end_range(s, &vertices, &indices);

    let s = begin_range(&vertices, &indices);
    append_elliptical_torus(
        &mut vertices,
        &mut indices,
        [0.0, -0.008, 0.0],
        0.018,
        0.018,
        0.0055,
        10,
        6,
    );
    let bell_loop = end_range(s, &vertices, &indices);

    let s = begin_range(&vertices, &indices);
    append_oriented_quad(
        &mut vertices,
        &mut indices,
        [0.0, -(bell_r + 0.032), bell_r + 0.003],
        [0.030, 0.005],
        [0.0, -0.32, 0.947],
    );
    let bell_slit = end_range(s, &vertices, &indices);

    let (fish_plaque, fish_ring, fish_detail) =
        append_fish_pendulum_tag(&mut vertices, &mut indices);

    // Count all cat vertices (forepaw/hindpaw unit, toes, and underside pads are drawn twice: left & right)
    let cat_buffer_verts = vertices.len() / CAT_VERTEX_FLOATS;
    let logical_cat_static_vertices = cat_buffer_verts
        + forepaw_unit.vertex_count
        + forepaw_toes.vertex_count
        + forepaw_pads.vertex_count
        + hindpaw_unit.vertex_count
        + hindpaw_pads.vertex_count;

    StaticCatMesh3d {
        vertices,
        indices,
        body,
        ear_left,
        ear_right,
        eye_left,
        eye_right,
        blush_left,
        blush_right,
        nose,
        whiskers,
        blep_tongue,
        yawn_cavity,
        yawn_tongue,
        forepaw_unit,
        forepaw_toes,
        forepaw_pads,
        hindpaw_unit,
        hindpaw_pads,
        collar_strap,
        bell_body,
        bell_loop,
        bell_slit,
        fish_plaque,
        fish_ring,
        fish_detail,
        logical_cat_static_vertices,
    }
}

/// Build the static multi-layer volumetric `PlushShells` mesh (`4` body shells at `[0.25, 0.50, 0.75, 1.0]`
/// and `3` ear shells per ear at `[0.33, 0.67, 1.0]`), extruding vertices gently along unit surface normals
/// with subtle downward fur droop and culling face-cleared triangles so eyes, nose, mouth, and blush
/// are never obscured.
pub fn build_plush_shells_mesh_3d() -> PlushShellsMesh3d {
    let mut vertices = Vec::with_capacity(6_800 * CAT_VERTEX_FLOATS);
    let mut indices = Vec::with_capacity(36_000);

    let body_profile = sample_catmull_rom_2d(&PEAR_PROFILE_CTRL, 33);
    let mut body_shells = [MeshRange::default(); 4];
    for (idx, &frac) in BODY_PLUSH_SHELL_FRACS.iter().enumerate() {
        let s = begin_range(&vertices, &indices);
        append_plush_lathe_shell(
            &mut vertices,
            &mut indices,
            &body_profile,
            40,
            Z_SCALE,
            PART_BODY,
            frac,
            evaluate_body_plush_fluff_mask,
        );
        body_shells[idx] = end_range(s, &vertices, &indices);
    }

    let ear_profile = sample_catmull_rom_2d(&EAR_PROFILE_CTRL, 14);
    let mut ear_left_shells = [MeshRange::default(); 3];
    for (idx, &frac) in EAR_PLUSH_SHELL_FRACS.iter().enumerate() {
        let s = begin_range(&vertices, &indices);
        append_plush_lathe_shell(
            &mut vertices,
            &mut indices,
            &ear_profile,
            20,
            0.56,
            PART_EAR_LEFT,
            frac,
            evaluate_ear_plush_fluff_mask,
        );
        ear_left_shells[idx] = end_range(s, &vertices, &indices);
    }

    let mut ear_right_shells = [MeshRange::default(); 3];
    for (idx, &frac) in EAR_PLUSH_SHELL_FRACS.iter().enumerate() {
        let s = begin_range(&vertices, &indices);
        append_plush_lathe_shell(
            &mut vertices,
            &mut indices,
            &ear_profile,
            20,
            0.56,
            PART_EAR_RIGHT,
            frac,
            evaluate_ear_plush_fluff_mask,
        );
        ear_right_shells[idx] = end_range(s, &vertices, &indices);
    }

    PlushShellsMesh3d {
        vertices,
        indices,
        body_shells,
        ear_left_shells,
        ear_right_shells,
    }
}

#[allow(clippy::too_many_arguments)]
fn append_plush_lathe_shell<F>(
    vertices: &mut Vec<f32>,
    indices: &mut Vec<u16>,
    profile: &[(f32, f32)],
    sectors: u16,
    z_scale: f32,
    part_id: f32,
    shell_frac: f32,
    mask_fn: F,
) where
    F: Fn([f32; 3]) -> f32,
{
    let rings = profile.len();
    if rings < 2 || sectors < 3 {
        return;
    }

    let base = (vertices.len() / CAT_VERTEX_FLOATS) as u16;
    let stride = sectors + 1;
    let mut masks = Vec::with_capacity(rings * (stride as usize));

    for (r_idx, &(rad, y)) in profile.iter().enumerate() {
        let prev = profile[r_idx.saturating_sub(1)];
        let next = profile[(r_idx + 1).min(rings - 1)];
        let dr = next.0 - prev.0;
        let dy = next.1 - prev.1;
        let is_bottom_pole = r_idx == 0 && rad <= 1e-5;
        let is_top_pole = r_idx + 1 == rings && rad <= 1e-5;

        for s_idx in 0..=sectors {
            let theta = (f32::from(s_idx) / f32::from(sectors)) * TAU;
            let (sin_t, cos_t) = theta.sin_cos();

            let rest = [rad * sin_t, y, rad * cos_t * z_scale];
            let normal = if is_bottom_pole {
                [0.0, -1.0, 0.0]
            } else if is_top_pole {
                [0.0, 1.0, 0.0]
            } else {
                normalize3([dy * sin_t, -dr, (dy * cos_t) / z_scale.max(0.1)])
            };
            let fluff_mask = mask_fn(rest);
            let push = BASE_PLUSH_SHELL_THICKNESS * shell_frac * fluff_mask;
            let droop = 0.008 * shell_frac * shell_frac * fluff_mask;
            let extruded = [
                rest[0] + normal[0] * push,
                rest[1] + normal[1] * push - droop,
                rest[2] + normal[2] * push,
            ];
            push_cat_vertex(vertices, extruded, normal, rest, fluff_mask, part_id);
            masks.push(fluff_mask);
        }
    }

    for r in 0..((rings - 1) as u16) {
        for s in 0..sectors {
            let o00 = (r * stride + s) as usize;
            let o01 = o00 + 1;
            let o10 = o00 + (stride as usize);
            let o11 = o10 + 1;

            if masks[o00].max(masks[o01]).max(masks[o10]) >= 0.04 {
                indices.extend_from_slice(&[
                    base + o00 as u16,
                    base + o01 as u16,
                    base + o10 as u16,
                ]);
            }
            if masks[o01].max(masks[o11]).max(masks[o10]) >= 0.04 {
                indices.extend_from_slice(&[
                    base + o01 as u16,
                    base + o11 as u16,
                    base + o10 as u16,
                ]);
            }
        }
    }
}

/// Regenerate the dynamic curved 3D tubes (left & right cubic-Bezier forelimbs, 6-point Catmull-Rom
/// multi-mode tail, and curved closed mouth `w`/smile) for `frame` into `out` with zero heap reallocations.
pub fn update_dynamic_cat_mesh_3d(frame: &EvaluatedCatFrame3d, out: &mut DynamicCatMesh3d) {
    out.vertices.clear();
    out.indices.clear();

    // 1. Left & right tapered plush forelimbs (`18` rings x `12` radial + end cap)
    let build_arm_curve = |side: f32, shoulder: [f32; 3], hand: [f32; 3]| -> Vec<[f32; 3]> {
        let c1 = [
            lerp(shoulder[0], hand[0], 0.34) + side * 0.085,
            lerp(shoulder[1], hand[1], 0.36) + 0.03,
            lerp(shoulder[2], hand[2], 0.34) + 0.065,
        ];
        let c2 = [
            lerp(shoulder[0], hand[0], 0.68) + side * 0.055,
            lerp(shoulder[1], hand[1], 0.72) + 0.015,
            lerp(shoulder[2], hand[2], 0.70) + 0.055,
        ];
        let steps = 18;
        let mut pts = Vec::with_capacity(steps);
        for i in 0..steps {
            let t = (i as f32) / ((steps - 1) as f32);
            pts.push(cubic_bezier_3d(shoulder, c1, c2, hand, t));
        }
        pts
    };

    let s = begin_range(&out.vertices, &out.indices);
    let left_pts = build_arm_curve(-1.0, frame.shoulder_left_world, frame.forepaw_left_world);
    append_taper_tube(
        &mut out.vertices,
        &mut out.indices,
        &left_pts,
        12,
        |t| 0.146 * (1.0 - 0.25 * t),
        true,
        PART_ARM_LEFT,
    );
    out.arm_left = end_range(s, &out.vertices, &out.indices);

    let s = begin_range(&out.vertices, &out.indices);
    let right_pts = build_arm_curve(1.0, frame.shoulder_right_world, frame.forepaw_right_world);
    append_taper_tube(
        &mut out.vertices,
        &mut out.indices,
        &right_pts,
        12,
        |t| 0.146 * (1.0 - 0.25 * t),
        true,
        PART_ARM_RIGHT,
    );
    out.arm_right = end_range(s, &out.vertices, &out.indices);

    // 2. Multi-mode 3D tail tube (`26` rings x `14` radial + rounded tip cap)
    let s = begin_range(&out.vertices, &out.indices);
    let tail_pts = sample_catmull_rom_3d(&frame.tail_ctrl_world, 26);
    let r_scale = frame.tail_radius_scale;
    append_taper_tube(
        &mut out.vertices,
        &mut out.indices,
        &tail_pts,
        14,
        |t| {
            let plume_swell = 1.0 + 0.22 * (t * PI).sin();
            0.098 * r_scale * plume_swell * (1.0 - 0.22 * t)
        },
        true,
        PART_TAIL,
    );
    out.tail = end_range(s, &out.vertices, &out.indices);

    // 3. Curved closed feline mouth (`w` -> happy smile) on `head_mount`
    let s = begin_range(&out.vertices, &out.indices);
    let smile = frame.mouth_smile_amount.clamp(0.0, 1.0);
    let nose_y = -0.042;
    let base_y = nose_y - 0.032;
    let half_w = 0.064;
    let mouth_steps = 20;
    let mut mouth_pts = Vec::with_capacity(mouth_steps);
    for i in 0..mouth_steps {
        let t = (i as f32) / ((mouth_steps - 1) as f32);
        let x = lerp(-half_w, half_w, t);
        let w_y = base_y - 0.020 * ((x.abs() / half_w) * PI).sin();
        let smile_y = base_y + 0.006 - 0.032 * (t * PI).sin();
        let y = lerp(w_y, smile_y, smile);
        let z = pear_surface_z(x, y) + 0.024;
        mouth_pts.push([x, y, z]);
    }
    append_taper_tube(
        &mut out.vertices,
        &mut out.indices,
        &mouth_pts,
        5,
        |t| 0.0052 * (0.75 + 0.25 * (t * PI).sin()),
        false,
        PART_SOLID_OR_DECAL,
    );
    out.closed_mouth = end_range(s, &out.vertices, &out.indices);

    // 4. Expressive curved surface-conforming 3D eyebrows above left & right eyes
    let build_brow = |side: f32, out_v: &mut Vec<f32>, out_i: &mut Vec<u16>| -> MeshRange {
        let start = begin_range(out_v, out_i);
        let cx = side * 0.228;
        let base_y = 0.286 + frame.brow_raise;
        let furrow = frame.brow_furrow;
        let arc = frame.brow_arc;
        let steps = 9;
        let mut brow_pts = Vec::with_capacity(steps);
        for i in 0..steps {
            // `u = 0` at inner nasal end -> `u = 1` at outer temple end
            let u = (i as f32) / ((steps - 1) as f32);
            let x = cx + side * lerp(-0.072, 0.076, u);
            let angry_slant = lerp(-0.032, 0.022, u) * furrow;
            let gentle_arch = (u * PI).sin() * arc * (1.0 - 0.55 * furrow);
            let y = base_y + gentle_arch + angry_slant;
            let z = pear_surface_z(x, y) + 0.023;
            brow_pts.push([x, y, z]);
        }
        append_taper_tube(
            out_v,
            out_i,
            &brow_pts,
            4,
            |t| 0.0062 * (0.52 + 0.48 * (t * PI).sin()),
            false,
            PART_SOLID_OR_DECAL,
        );
        end_range(start, out_v, out_i)
    };
    out.eyebrow_left = build_brow(-1.0, &mut out.vertices, &mut out.indices);
    out.eyebrow_right = build_brow(1.0, &mut out.vertices, &mut out.indices);
}

fn append_lathe_mesh(
    vertices: &mut Vec<f32>,
    indices: &mut Vec<u16>,
    profile: &[(f32, f32)],
    sectors: u16,
    z_scale: f32,
    part_id: f32,
) {
    let rings = profile.len();
    if rings < 2 || sectors < 3 {
        return;
    }

    let base = (vertices.len() / CAT_VERTEX_FLOATS) as u16;
    let stride = sectors + 1;

    for (r_idx, &(rad, y)) in profile.iter().enumerate() {
        let prev = profile[r_idx.saturating_sub(1)];
        let next = profile[(r_idx + 1).min(rings - 1)];
        let dr = next.0 - prev.0;
        let dy = next.1 - prev.1;
        let is_bottom_pole = r_idx == 0 && rad <= 1e-5;
        let is_top_pole = r_idx + 1 == rings && rad <= 1e-5;

        for s_idx in 0..=sectors {
            let theta = (f32::from(s_idx) / f32::from(sectors)) * TAU;
            let (sin_t, cos_t) = theta.sin_cos();

            let pos = [rad * sin_t, y, rad * cos_t * z_scale];
            let normal = if is_bottom_pole {
                [0.0, -1.0, 0.0]
            } else if is_top_pole {
                [0.0, 1.0, 0.0]
            } else {
                // Outward normal accounting for profile slope `(dr, dy)` and elliptical `z_scale`
                normalize3([dy * sin_t, -dr, (dy * cos_t) / z_scale.max(0.1)])
            };
            push_cat_vertex(vertices, pos, normal, pos, 0.0, part_id);
        }
    }

    for r in 0..((rings - 1) as u16) {
        for s in 0..sectors {
            let i00 = base + r * stride + s;
            let i01 = i00 + 1;
            let i10 = i00 + stride;
            let i11 = i10 + 1;
            indices.extend_from_slice(&[i00, i01, i10, i01, i11, i10]);
        }
    }
}

fn append_curved_face_patch(
    vertices: &mut Vec<f32>,
    indices: &mut Vec<u16>,
    center_xy: [f32; 2],
    radii_xy: [f32; 2],
    z_offset: f32,
    segs: u16,
) {
    let base = (vertices.len() / CAT_VERTEX_FLOATS) as u16;
    let stride = segs + 1;
    let eps = 0.008_f32;

    for iy in 0..=segs {
        let v = (f32::from(iy) / f32::from(segs)) * 2.0 - 1.0;
        for ix in 0..=segs {
            let u = (f32::from(ix) / f32::from(segs)) * 2.0 - 1.0;
            let x = center_xy[0] + u * radii_xy[0];
            let y = center_xy[1] + v * radii_xy[1];
            let z = pear_surface_z(x, y) + z_offset;

            let dz_dx = (pear_surface_z(x + eps, y) - pear_surface_z(x - eps, y)) / (2.0 * eps);
            let dz_dy = (pear_surface_z(x, y + eps) - pear_surface_z(x, y - eps)) / (2.0 * eps);
            let normal = normalize3([-dz_dx, -dz_dy, 1.0]);

            push_cat_vertex(
                vertices,
                [x, y, z],
                normal,
                [u, v, 0.0],
                0.0,
                PART_SOLID_OR_DECAL,
            );
        }
    }

    for iy in 0..segs {
        for ix in 0..segs {
            let i00 = base + iy * stride + ix;
            let i01 = i00 + 1;
            let i10 = i00 + stride;
            let i11 = i10 + 1;
            indices.extend_from_slice(&[i00, i01, i10, i01, i11, i10]);
        }
    }
}

fn append_plush_nose(vertices: &mut Vec<f32>, indices: &mut Vec<u16>) {
    let ny = -0.042_f32;
    let nz = pear_surface_z(0.0, ny) + 0.023;
    let rings = 5_u16;
    let sectors = 12_u16;
    let base = (vertices.len() / CAT_VERTEX_FLOATS) as u16;
    let stride = sectors + 1;

    for r in 0..=rings {
        let v = f32::from(r) / f32::from(rings);
        let phi = v * PI * 0.52;
        let (sin_p, cos_p) = phi.sin_cos();
        for s in 0..=sectors {
            let theta = (f32::from(s) / f32::from(sectors)) * TAU;
            let (sin_t, cos_t) = theta.sin_cos();
            // Cute inverted-triangle feline nose silhouette (wider rounded top, dainty bottom tip)
            let tri_w = 1.0 + 0.24 * sin_t;
            let ux = sin_p * cos_t * tri_w;
            let uy = sin_p * sin_t * (if sin_t < 0.0 { 1.15 } else { 0.82 });
            let uz = cos_p;
            let pos = [ux * 0.036, ny + uy * 0.026, nz + uz * 0.015];
            let nrm = normalize3([ux * 0.7, uy * 0.8, uz.max(0.15)]);
            push_cat_vertex(vertices, pos, nrm, pos, 0.0, PART_SOLID_OR_DECAL);
        }
    }

    for r in 0..rings {
        for s in 0..sectors {
            let i00 = base + r * stride + s;
            let i01 = i00 + 1;
            let i10 = i00 + stride;
            let i11 = i10 + 1;
            indices.extend_from_slice(&[i00, i10, i01, i01, i10, i11]);
        }
    }
}

fn append_cheek_whiskers(vertices: &mut Vec<f32>, indices: &mut Vec<u16>) {
    let x_base = 0.38_f32;
    for side in [-1.0_f32, 1.0] {
        for i in 0..3 {
            let y0 = -0.085 - (i as f32) * 0.048;
            let x0 = side * x_base;
            let z0 = pear_surface_z(x0, y0) + 0.012;
            let a = [x0, y0, z0];
            let c = [
                side * (x_base + 0.10),
                y0 - (0.008 + (i as f32) * 0.006),
                z0 - 0.03,
            ];
            let b = [
                side * (x_base + 0.20),
                y0 - (0.022 + (i as f32) * 0.016),
                z0 - 0.09,
            ];
            let steps = 7;
            let mut pts = Vec::with_capacity(steps);
            for k in 0..steps {
                let t = (k as f32) / ((steps - 1) as f32);
                let u = 1.0 - t;
                pts.push([
                    u * u * a[0] + 2.0 * u * t * c[0] + t * t * b[0],
                    u * u * a[1] + 2.0 * u * t * c[1] + t * t * b[1],
                    u * u * a[2] + 2.0 * u * t * c[2] + t * t * b[2],
                ]);
            }
            append_taper_tube(
                vertices,
                indices,
                &pts,
                4,
                |t| 0.0046 * (1.0 - 0.65 * t),
                false,
                PART_SOLID_OR_DECAL,
            );
        }
    }
}

fn append_open_mouth_cavity(vertices: &mut Vec<f32>, indices: &mut Vec<u16>) {
    let center = [0.0_f32, -0.052, 0.0];
    let center_idx = push_cat_vertex(
        vertices,
        center,
        [0.0, 0.0, 1.0],
        center,
        0.0,
        PART_SOLID_OR_DECAL,
    );
    let segs = 24_u16;
    let ring_start = (vertices.len() / CAT_VERTEX_FLOATS) as u16;
    for i in 0..=segs {
        let theta = (f32::from(i) / f32::from(segs)) * TAU;
        let (st, ct) = theta.sin_cos();
        let x = ct * 0.068;
        // Cute feline `ω` upper lip dip at top (`st > 0`) + rounded lower jaw (`st < 0`)
        let y = if st >= 0.0 {
            -0.014 + st * 0.014 - 0.008 * (1.0 - ct.abs()).powi(2)
        } else {
            -0.014 + st * 0.088
        };
        push_cat_vertex(
            vertices,
            [x, y, 0.0],
            [0.0, 0.0, 1.0],
            [x, y, 0.0],
            0.0,
            PART_SOLID_OR_DECAL,
        );
    }
    for i in 0..segs {
        indices.extend_from_slice(&[center_idx, ring_start + i, ring_start + i + 1]);
    }
}

fn append_open_mouth_tongue(vertices: &mut Vec<f32>, indices: &mut Vec<u16>) {
    let z = 0.003_f32;
    let center = [0.0_f32, -0.074, z];
    let center_idx = push_cat_vertex(
        vertices,
        center,
        [0.0, 0.0, 1.0],
        center,
        0.0,
        PART_SOLID_OR_DECAL,
    );
    let segs = 18_u16;
    let ring_start = (vertices.len() / CAT_VERTEX_FLOATS) as u16;
    for i in 0..=segs {
        let theta = (f32::from(i) / f32::from(segs)) * TAU;
        let (st, ct) = theta.sin_cos();
        let x = ct * 0.044;
        let y = -0.072 + st * (if st >= 0.0 { 0.018 } else { 0.024 });
        push_cat_vertex(
            vertices,
            [x, y, z],
            [0.0, 0.0, 1.0],
            [x, y, z],
            0.0,
            PART_SOLID_OR_DECAL,
        );
    }
    for i in 0..segs {
        indices.extend_from_slice(&[center_idx, ring_start + i, ring_start + i + 1]);
    }
}

fn append_plush_paw_unit(
    vertices: &mut Vec<f32>,
    indices: &mut Vec<u16>,
    rings: u16,
    sectors: u16,
) {
    let base = (vertices.len() / CAT_VERTEX_FLOATS) as u16;
    let stride = sectors + 1;

    for r in 0..=rings {
        let v = f32::from(r) / f32::from(rings);
        let phi = v * PI;
        let (sin_p, cos_p) = phi.sin_cos();
        for s in 0..=sectors {
            let theta = (f32::from(s) / f32::from(sectors)) * TAU;
            let (sin_t, cos_t) = theta.sin_cos();
            let ux = sin_p * sin_t;
            let uy = cos_p;
            let uz = sin_p * cos_t;

            // Plump front-widened mochi paw with softly flattened desk sole (`uy < 0`)
            let y_flat = if uy < 0.0 { uy * 0.48 } else { uy };
            let pos = [ux * (1.0 + 0.10 * uz), y_flat, uz];
            let nrm = normalize3([ux, if uy < 0.0 { uy * 2.0 } else { uy }, uz]);
            push_cat_vertex(vertices, pos, nrm, pos, 1.0, PART_PAW);
        }
    }

    for r in 0..rings {
        for s in 0..sectors {
            let i00 = base + r * stride + s;
            let i01 = i00 + 1;
            let i10 = i00 + stride;
            let i11 = i10 + 1;
            indices.extend_from_slice(&[i00, i01, i10, i01, i11, i10]);
        }
    }
}

fn append_paw_toe_creases(vertices: &mut Vec<f32>, indices: &mut Vec<u16>) {
    for sx in [-0.29_f32, 0.29] {
        let base = (vertices.len() / CAT_VERTEX_FLOATS) as u16;
        let hw = 0.032_f32;
        let pts = [
            ([sx - hw, 0.60, 0.62], [0.0, 0.85, 0.52]),
            ([sx + hw, 0.60, 0.62], [0.0, 0.85, 0.52]),
            ([sx + hw, 0.34, 0.93], [0.0, 0.42, 0.91]),
            ([sx - hw, 0.34, 0.93], [0.0, 0.42, 0.91]),
        ];
        for (p, n) in pts {
            push_cat_vertex(vertices, p, n, p, 1.0, PART_SOLID_OR_DECAL);
        }
        indices.extend_from_slice(&[base, base + 2, base + 1, base, base + 3, base + 2]);
    }
}

/// Cute rounded 3D droplet `blep` tongue peeking slightly below the closed `w` mouth apex.
fn append_blep_tongue(vertices: &mut Vec<f32>, indices: &mut Vec<u16>) {
    let rings = 5_u16;
    let sectors = 10_u16;
    let base = (vertices.len() / CAT_VERTEX_FLOATS) as u16;
    let stride = sectors + 1;

    for r in 0..=rings {
        let v = f32::from(r) / f32::from(rings);
        let phi = v * PI * 0.52;
        let (sin_p, cos_p) = phi.sin_cos();
        for s in 0..=sectors {
            let theta = (f32::from(s) / f32::from(sectors)) * TAU;
            let (sin_t, cos_t) = theta.sin_cos();
            let ux = sin_p * cos_t;
            let uy = sin_p * sin_t;
            let uz = cos_p;
            // Plump rounded lower tongue tip (`uy < 0`) + subtle central vertical dimple groove
            let x = ux * 0.025 * (1.0 - 0.14 * uy.max(0.0));
            let y = -0.022 + uy * (if uy < 0.0 { 0.025 } else { 0.018 });
            let groove = 0.0022 * (1.0 - (ux.abs() / 0.38).clamp(0.0, 1.0)) * (1.0 - v * 0.5);
            let z = (uz * 0.0085 - groove).max(0.0);
            let nrm = normalize3([ux * 0.55, uy * 0.60, uz.max(0.25)]);
            push_cat_vertex(
                vertices,
                [x, y, z],
                nrm,
                [x, y, z],
                0.0,
                PART_SOLID_OR_DECAL,
            );
        }
    }

    for r in 0..rings {
        for s in 0..sectors {
            let i00 = base + r * stride + s;
            let i01 = i00 + 1;
            let i10 = i00 + stride;
            let i11 = i10 + 1;
            indices.extend_from_slice(&[i00, i10, i01, i01, i10, i11]);
        }
    }
}

/// Sculpted 3D underside paw pads (1 bilobed main metacarpal palm cushion + 3 oval toe beans)
/// placed on the front-lower sole of the unit paw so toe beans stay tucked when resting flat and
/// peek naturally when paws lift, strike keycaps, or dangle during scruff drag.
fn append_underside_paw_pads(vertices: &mut Vec<f32>, indices: &mut Vec<u16>, scale: f32) {
    // 1. Plump heart-lobed main metacarpal palm cushion on the underside sole (`y ≈ -0.46`)
    {
        let rings = 4_u16;
        let sectors = 8_u16;
        let base = (vertices.len() / CAT_VERTEX_FLOATS) as u16;
        let stride = sectors + 1;
        for r in 0..=rings {
            let phi = (f32::from(r) / f32::from(rings)) * PI;
            let (sin_p, cos_p) = phi.sin_cos();
            for s in 0..=sectors {
                let theta = (f32::from(s) / f32::from(sectors)) * TAU;
                let (sin_t, cos_t) = theta.sin_cos();
                let ux = sin_p * sin_t;
                let uy = cos_p;
                let uz = sin_p * cos_t;
                let lobe = 1.0 + 0.14 * (2.0 * theta).cos();
                let pos = [
                    ux * 0.31 * scale * lobe,
                    -0.445 + uy * 0.085 * scale,
                    0.10 + uz * 0.24 * scale,
                ];
                let nrm = normalize3([ux * 0.45, uy * 1.35, uz * 0.55]);
                push_cat_vertex(vertices, pos, nrm, pos, 1.0, PART_SOLID_OR_DECAL);
            }
        }
        for r in 0..rings {
            for s in 0..sectors {
                let i00 = base + r * stride + s;
                let i01 = i00 + 1;
                let i10 = i00 + stride;
                let i11 = i10 + 1;
                indices.extend_from_slice(&[i00, i01, i10, i01, i11, i10]);
            }
        }
    }

    // 2. Three sculpted oval toe beans curved along the front-underside toe line
    let beans: [([f32; 3], [f32; 3], f32); 3] = [
        ([-0.36, -0.345, 0.58], [0.125, 0.088, 0.155], -0.28),
        ([0.00, -0.355, 0.69], [0.132, 0.090, 0.165], 0.00),
        ([0.36, -0.345, 0.58], [0.125, 0.088, 0.155], 0.28),
    ];
    for (center, radii, yaw) in beans {
        let (sy, cy) = yaw.sin_cos();
        let rings = 4_u16;
        let sectors = 6_u16;
        let base = (vertices.len() / CAT_VERTEX_FLOATS) as u16;
        let stride = sectors + 1;
        for r in 0..=rings {
            let phi = (f32::from(r) / f32::from(rings)) * PI;
            let (sin_p, cos_p) = phi.sin_cos();
            for s in 0..=sectors {
                let theta = (f32::from(s) / f32::from(sectors)) * TAU;
                let (sin_t, cos_t) = theta.sin_cos();
                let lx = sin_p * sin_t * radii[0] * scale;
                let ly = cos_p * radii[1] * scale;
                let lz = sin_p * cos_t * radii[2] * scale;
                let rx = lx * cy + lz * sy;
                let rz = -lx * sy + lz * cy;
                let pos = [center[0] + rx, center[1] + ly, center[2] + rz];
                let nx0 = sin_p * sin_t / radii[0];
                let ny0 = cos_p / radii[1];
                let nz0 = sin_p * cos_t / radii[2];
                let nrm = normalize3([nx0 * cy + nz0 * sy, ny0, -nx0 * sy + nz0 * cy]);
                push_cat_vertex(vertices, pos, nrm, pos, 1.0, PART_SOLID_OR_DECAL);
            }
        }
        for r in 0..rings {
            for s in 0..sectors {
                let i00 = base + r * stride + s;
                let i01 = i00 + 1;
                let i10 = i00 + stride;
                let i11 = i10 + 1;
                indices.extend_from_slice(&[i00, i01, i10, i01, i11, i10]);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn append_elliptical_torus(
    vertices: &mut Vec<f32>,
    indices: &mut Vec<u16>,
    center: [f32; 3],
    major_rx: f32,
    major_rz: f32,
    tube_r: f32,
    major_segs: u16,
    minor_segs: u16,
) {
    let base = (vertices.len() / CAT_VERTEX_FLOATS) as u16;
    let stride = minor_segs + 1;

    for i in 0..=major_segs {
        let u = (f32::from(i) / f32::from(major_segs)) * TAU;
        let (sin_u, cos_u) = u.sin_cos();
        let radial = normalize3([sin_u / major_rx.max(1e-4), 0.0, cos_u / major_rz.max(1e-4)]);
        let cx = center[0] + sin_u * major_rx;
        let cy = center[1];
        let cz = center[2] + cos_u * major_rz;

        for j in 0..=minor_segs {
            let v = (f32::from(j) / f32::from(minor_segs)) * TAU;
            let (sin_v, cos_v) = v.sin_cos();
            let nrm = normalize3([radial[0] * cos_v, sin_v, radial[2] * cos_v]);
            let pos = [
                cx + nrm[0] * tube_r,
                cy + nrm[1] * tube_r,
                cz + nrm[2] * tube_r,
            ];
            push_cat_vertex(vertices, pos, nrm, pos, 0.0, PART_SOLID_OR_DECAL);
        }
    }

    for i in 0..major_segs {
        for j in 0..minor_segs {
            let i00 = base + i * stride + j;
            let i01 = i00 + 1;
            let i10 = i00 + stride;
            let i11 = i10 + 1;
            indices.extend_from_slice(&[i00, i01, i10, i01, i11, i10]);
        }
    }
}

fn append_uv_sphere(
    vertices: &mut Vec<f32>,
    indices: &mut Vec<u16>,
    center: [f32; 3],
    radii: [f32; 3],
    rings: u16,
    sectors: u16,
) {
    let base = (vertices.len() / CAT_VERTEX_FLOATS) as u16;
    let stride = sectors + 1;

    for r in 0..=rings {
        let phi = (f32::from(r) / f32::from(rings)) * PI;
        let (sin_p, cos_p) = phi.sin_cos();
        for s in 0..=sectors {
            let theta = (f32::from(s) / f32::from(sectors)) * TAU;
            let (sin_t, cos_t) = theta.sin_cos();
            let ux = sin_p * sin_t;
            let uy = cos_p;
            let uz = sin_p * cos_t;
            let pos = [
                center[0] + ux * radii[0],
                center[1] + uy * radii[1],
                center[2] + uz * radii[2],
            ];
            let nrm = normalize3([
                ux / radii[0].max(1e-4),
                uy / radii[1].max(1e-4),
                uz / radii[2].max(1e-4),
            ]);
            push_cat_vertex(vertices, pos, nrm, pos, 0.0, PART_SOLID_OR_DECAL);
        }
    }

    for r in 0..rings {
        for s in 0..sectors {
            let i00 = base + r * stride + s;
            let i01 = i00 + 1;
            let i10 = i00 + stride;
            let i11 = i10 + 1;
            indices.extend_from_slice(&[i00, i01, i10, i01, i11, i10]);
        }
    }
}

fn append_oriented_quad(
    vertices: &mut Vec<f32>,
    indices: &mut Vec<u16>,
    center: [f32; 3],
    half_xy: [f32; 2],
    normal: [f32; 3],
) {
    let n = normalize3(normal);
    let right = normalize3(cross3([0.0, 1.0, 0.0], n));
    let up = normalize3(cross3(n, right));
    let base = (vertices.len() / CAT_VERTEX_FLOATS) as u16;
    for (sx, sy) in [(-1.0_f32, -1.0_f32), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
        let p = add3(
            center,
            add3(scale3(right, sx * half_xy[0]), scale3(up, sy * half_xy[1])),
        );
        push_cat_vertex(vertices, p, n, p, 0.0, PART_SOLID_OR_DECAL);
    }
    indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}

/// Build the official 8-Bezier chubby fish-shaped pendulum name tag plaque, top hanging ring,
/// and cute engraved front fish eye/gill medallion detail.
///
/// The pivot `(0, 0, 0)` sits at the top collar jump-ring so rotating by `pose.tag_swing_angle`
/// swings the fish tag like a real physical pendulum below the bell!
fn append_fish_pendulum_tag(
    vertices: &mut Vec<f32>,
    indices: &mut Vec<u16>,
) -> (MeshRange, MeshRange, MeshRange) {
    let w = 0.40_f32;
    let h = w * (288.0 / 512.0);
    let sx = w / 0.54;
    let sy = h / 0.304;
    let hang_top_y = 0.146 * sy;
    let y_shift = -(hang_top_y + 0.020);

    let bez2 = |p0: (f32, f32), p1: (f32, f32), p2: (f32, f32), p3: (f32, f32), t: f32| {
        let u = 1.0 - t;
        let uu = u * u;
        let tt = t * t;
        (
            (uu * u * p0.0 + 3.0 * uu * t * p1.0 + 3.0 * u * tt * p2.0 + tt * t * p3.0) * sx,
            (uu * u * p0.1 + 3.0 * uu * t * p1.1 + 3.0 * u * tt * p2.1 + tt * t * p3.1) * sy
                + y_shift,
        )
    };

    type CubicBez2d = [(f32, f32); 4];
    let segs: [CubicBez2d; 8] = [
        [
            (-0.268, 0.0),
            (-0.265, 0.112),
            (-0.155, 0.150),
            (-0.045, 0.150),
        ],
        [
            (-0.045, 0.150),
            (0.055, 0.150),
            (0.120, 0.088),
            (0.150, 0.038),
        ],
        [
            (0.150, 0.038),
            (0.185, 0.082),
            (0.232, 0.125),
            (0.265, 0.118),
        ],
        [(0.265, 0.118), (0.275, 0.095), (0.245, 0.036), (0.214, 0.0)],
        [
            (0.214, 0.0),
            (0.245, -0.036),
            (0.275, -0.095),
            (0.265, -0.118),
        ],
        [
            (0.265, -0.118),
            (0.232, -0.125),
            (0.185, -0.082),
            (0.150, -0.038),
        ],
        [
            (0.150, -0.038),
            (0.120, -0.088),
            (0.055, -0.150),
            (-0.045, -0.150),
        ],
        [
            (-0.045, -0.150),
            (-0.155, -0.150),
            (-0.265, -0.112),
            (-0.268, 0.0),
        ],
    ];

    let mut outline = Vec::with_capacity(40);
    for [p0, p1, p2, p3] in segs {
        for step in 0..5 {
            let t = (step as f32) / 5.0;
            outline.push(bez2(p0, p1, p2, p3, t));
        }
    }
    let n = outline.len();
    let half_t = 0.016_f32;
    // Note: `outline` traces clockwise (`-X -> +Y -> +X -> -Y`); split into plump body fan
    // (`center_body`) and tail-fin fan (`center_tail`) so every triangle stays strictly inside
    // the concave V-notched fish silhouette with clean outward CCW winding!
    let s_plaque = begin_range(vertices, indices);
    let body_center = [-0.04 * sx, y_shift];
    let tail_center = [0.215 * sx, y_shift];
    let uv_min_x = -0.270 * sx;
    let uv_span_x = (0.545 * sx).max(1e-4);
    let uv_max_y = y_shift + 0.150 * sy;
    let uv_span_y = (0.300 * sy).max(1e-4);
    let front_uv = |x: f32, y: f32| -> [f32; 3] {
        [
            ((x - uv_min_x) / uv_span_x).clamp(0.0, 1.0),
            ((uv_max_y - y) / uv_span_y).clamp(0.0, 1.0),
            1.0,
        ]
    };
    let back_uv = |x: f32, y: f32| -> [f32; 3] {
        let f = front_uv(x, y);
        [f[0], f[1], 1.0]
    };

    // Front face (+Z, UV-mapped for engraved inscription texture + diagonal glint)
    let f_body_c = push_cat_vertex(
        vertices,
        [body_center[0], body_center[1], half_t],
        [0.0, 0.0, 1.0],
        front_uv(body_center[0], body_center[1]),
        0.0,
        PART_SOLID_OR_DECAL,
    );
    let f_tail_c = push_cat_vertex(
        vertices,
        [tail_center[0], tail_center[1], half_t],
        [0.0, 0.0, 1.0],
        front_uv(tail_center[0], tail_center[1]),
        0.0,
        PART_SOLID_OR_DECAL,
    );
    let f_ring_start = (vertices.len() / CAT_VERTEX_FLOATS) as u16;
    for &(ox, oy) in &outline {
        push_cat_vertex(
            vertices,
            [ox, oy, half_t],
            [0.0, 0.0, 1.0],
            front_uv(ox, oy),
            0.0,
            PART_SOLID_OR_DECAL,
        );
    }
    for i in 0..n {
        let next = (i + 1) % n;
        let is_tail_fin = (10..30).contains(&i);
        let c_idx = if is_tail_fin { f_tail_c } else { f_body_c };
        // Outline is CW in XY, so `(c_idx, next, i)` is CCW facing `+Z`!
        indices.extend_from_slice(&[c_idx, f_ring_start + next as u16, f_ring_start + i as u16]);
    }
    // Bridge the narrow tail waist `(10, 30)` between body center and tail center
    indices.extend_from_slice(&[
        f_body_c,
        f_tail_c,
        f_ring_start + 10,
        f_body_c,
        f_ring_start + 30,
        f_tail_c,
    ]);

    // Back face (-Z, preserving U = f[0] so the asymmetric fish head/tail silhouette aligns cleanly)
    let b_body_c = push_cat_vertex(
        vertices,
        [body_center[0], body_center[1], -half_t],
        [0.0, 0.0, -1.0],
        back_uv(body_center[0], body_center[1]),
        0.0,
        PART_SOLID_OR_DECAL,
    );
    let b_tail_c = push_cat_vertex(
        vertices,
        [tail_center[0], tail_center[1], -half_t],
        [0.0, 0.0, -1.0],
        back_uv(tail_center[0], tail_center[1]),
        0.0,
        PART_SOLID_OR_DECAL,
    );
    let b_ring_start = (vertices.len() / CAT_VERTEX_FLOATS) as u16;
    for &(ox, oy) in &outline {
        push_cat_vertex(
            vertices,
            [ox, oy, -half_t],
            [0.0, 0.0, -1.0],
            back_uv(ox, oy),
            0.0,
            PART_SOLID_OR_DECAL,
        );
    }
    for i in 0..n {
        let next = (i + 1) % n;
        let is_tail_fin = (10..30).contains(&i);
        let c_idx = if is_tail_fin { b_tail_c } else { b_body_c };
        indices.extend_from_slice(&[c_idx, b_ring_start + i as u16, b_ring_start + next as u16]);
    }
    indices.extend_from_slice(&[
        b_body_c,
        b_ring_start + 10,
        b_tail_c,
        b_body_c,
        b_tail_c,
        b_ring_start + 30,
    ]);

    // Extruded perimeter rim wall (`a_rest.z = 0.0` so shader shades rim as brushed metal)
    let wall_start = (vertices.len() / CAT_VERTEX_FLOATS) as u16;
    for i in 0..n {
        let prev = outline[(i + n - 1) % n];
        let next = outline[(i + 1) % n];
        let tx = next.0 - prev.0;
        let ty = next.1 - prev.1;
        // CW tangent `(tx, ty)` -> outward 2D normal is `(-ty, tx)`
        let nrm = normalize3([-ty, tx, 0.0]);
        let (ox, oy) = outline[i];
        let rim_uv = [front_uv(ox, oy)[0], front_uv(ox, oy)[1], 0.0];
        push_cat_vertex(
            vertices,
            [ox, oy, half_t],
            nrm,
            rim_uv,
            0.0,
            PART_SOLID_OR_DECAL,
        );
        push_cat_vertex(
            vertices,
            [ox, oy, -half_t],
            nrm,
            rim_uv,
            0.0,
            PART_SOLID_OR_DECAL,
        );
    }
    for i in 0..n {
        let next = (i + 1) % n;
        let f0 = wall_start + (i as u16) * 2;
        let b0 = f0 + 1;
        let f1 = wall_start + (next as u16) * 2;
        let b1 = f1 + 1;
        indices.extend_from_slice(&[f0, b0, f1, f1, b0, b1]);
    }
    let fish_plaque = end_range(s_plaque, vertices, indices);

    // Top metallic jump-ring eyelet connecting the fish dorsal edge to the collar pivot `(0, 0, 0)`
    let s_ring = begin_range(vertices, indices);
    append_elliptical_torus(
        vertices,
        indices,
        [-0.035 * sx, -0.012, 0.0],
        0.022,
        0.016,
        0.0055,
        12,
        6,
    );
    let fish_ring = end_range(s_ring, vertices, indices);

    // Cute engraved front fish eye dot near the left fish nose (`u ≈ 0.12`, clear of centered text)
    let s_detail = begin_range(vertices, indices);
    append_uv_sphere(
        vertices,
        indices,
        [-0.205 * sx, y_shift + 0.010 * sy, half_t + 0.0012],
        [0.011, 0.011, 0.004],
        6,
        8,
    );
    let fish_detail = end_range(s_detail, vertices, indices);

    (fish_plaque, fish_ring, fish_detail)
}

/// Rotation-minimizing Bishop-frame tapered 3D tube generator with optional hemispherical end cap.
///
/// Twist-free across all 3D angles (including upright startled tail bristle and high swan-neck arcs).
fn append_taper_tube<F>(
    vertices: &mut Vec<f32>,
    indices: &mut Vec<u16>,
    pts: &[[f32; 3]],
    radial_segs: u16,
    radius_fn: F,
    cap_end: bool,
    part_id: f32,
) where
    F: Fn(f32) -> f32,
{
    let n = pts.len();
    if n < 2 || radial_segs < 3 {
        return;
    }

    let base = (vertices.len() / CAT_VERTEX_FLOATS) as u16;
    let stride = radial_segs + 1;

    // Initial tangent & perpendicular Bishop normal frame
    let t0 = normalize3(sub3(pts[1], pts[0]));
    let ref_up = if t0[1].abs() < 0.88 {
        [0.0, 1.0, 0.0]
    } else {
        [0.0, 0.0, 1.0]
    };
    let mut b_vec = normalize3(cross3(t0, ref_up));
    let mut n_vec = normalize3(cross3(b_vec, t0));

    let mut last_tangent = t0;

    for (i, &p) in pts.iter().enumerate() {
        let tangent = if i == 0 {
            t0
        } else if i + 1 == n {
            normalize3(sub3(pts[n - 1], pts[n - 2]))
        } else {
            normalize3(sub3(pts[i + 1], pts[i - 1]))
        };

        // Parallel-transport `n_vec` onto plane orthogonal to `tangent`
        let projected = sub3(n_vec, scale3(tangent, dot3(n_vec, tangent)));
        n_vec = if dot3(projected, projected) > 1e-8 {
            normalize3(projected)
        } else {
            let fallback = if tangent[1].abs() < 0.88 {
                [0.0, 1.0, 0.0]
            } else {
                [1.0, 0.0, 0.0]
            };
            normalize3(cross3(fallback, tangent))
        };
        b_vec = normalize3(cross3(tangent, n_vec));
        last_tangent = tangent;

        let along = (i as f32) / ((n - 1) as f32);
        let rad = radius_fn(along).max(0.0008);

        for j in 0..=radial_segs {
            let theta = (f32::from(j) / f32::from(radial_segs)) * TAU;
            let (sin_a, cos_a) = theta.sin_cos();
            let ring_nrm = normalize3(add3(scale3(n_vec, cos_a), scale3(b_vec, sin_a)));
            let pos = add3(p, scale3(ring_nrm, rad));
            push_cat_vertex(vertices, pos, ring_nrm, pos, along, part_id);
        }
    }

    let ring_count = (n - 1) as u16;
    for i in 0..ring_count {
        for j in 0..radial_segs {
            let i00 = base + i * stride + j;
            let i01 = i00 + 1;
            let i10 = i00 + stride;
            let i11 = i10 + 1;
            indices.extend_from_slice(&[i00, i10, i01, i01, i10, i11]);
        }
    }

    if cap_end {
        let end_p = pts[n - 1];
        let end_r = radius_fn(1.0).max(0.0008);
        let cap_rings = 3_u16;
        let mut prev_ring_base = base + ring_count * stride;

        for cr in 1..=cap_rings {
            let v = f32::from(cr) / f32::from(cap_rings);
            let phi = v * (PI * 0.5);
            let (sin_p, cos_p) = phi.sin_cos();
            let cur_ring_base = (vertices.len() / CAT_VERTEX_FLOATS) as u16;

            for j in 0..=radial_segs {
                let theta = (f32::from(j) / f32::from(radial_segs)) * TAU;
                let (sin_a, cos_a) = theta.sin_cos();
                let radial_nrm = add3(scale3(n_vec, cos_a), scale3(b_vec, sin_a));
                let cap_nrm =
                    normalize3(add3(scale3(radial_nrm, cos_p), scale3(last_tangent, sin_p)));
                let pos = add3(end_p, scale3(cap_nrm, end_r));
                push_cat_vertex(vertices, pos, cap_nrm, pos, 1.0, part_id);
            }

            for j in 0..radial_segs {
                let i00 = prev_ring_base + j;
                let i01 = i00 + 1;
                let i10 = cur_ring_base + j;
                let i11 = i10 + 1;
                indices.extend_from_slice(&[i00, i10, i01, i01, i10, i11]);
            }
            prev_ring_base = cur_ring_base;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::egl3d::mesh::mat4_mul_point;
    use crate::renderer::MainPetScene;
    use kurocat_core::{all_breeds, ClickTarget, PetState};

    fn assert_mesh_buffer_topology_valid(
        label: &str,
        vertices: &[f32],
        indices: &[u16],
        ranges: &[(&str, MeshRange)],
    ) {
        assert_eq!(vertices.len() % CAT_VERTEX_FLOATS, 0);
        assert_eq!(indices.len() % 3, 0);

        let vert_count = vertices.len() / CAT_VERTEX_FLOATS;
        assert!(vert_count > 0, "{label}: empty vertex buffer");

        for v_idx in 0..vert_count {
            let b = v_idx * CAT_VERTEX_FLOATS;
            let slice = &vertices[b..b + CAT_VERTEX_FLOATS];
            for (k, &val) in slice.iter().enumerate() {
                assert!(
                    val.is_finite(),
                    "{label}: non-finite float at vertex {v_idx} scalar {k}: {val}"
                );
            }
            let n = [slice[3], slice[4], slice[5]];
            let n_len = length3(n);
            assert!(
                (n_len - 1.0).abs() < 1e-3,
                "{label}: non-unit normal at vertex {v_idx}: {n:?} (len={n_len})"
            );
        }

        for &(part_name, range) in ranges {
            assert!(
                range.vertex_count > 0 && range.index_count > 0,
                "{label}/{part_name}: empty MeshRange {range:?}"
            );
            assert_eq!(range.index_count % 3, 0);
            let start = range.first_index as usize;
            let end = start + (range.index_count as usize);
            assert!(end <= indices.len());
            let v_min = range.first_vertex;
            let v_max = range.first_vertex + range.vertex_count;
            for &idx in &indices[start..end] {
                let iu = idx as usize;
                assert!(
                    iu >= v_min && iu < v_max && iu < vert_count,
                    "{label}/{part_name}: index {iu} out of range [{v_min}, {v_max}) (total {vert_count})"
                );
            }
        }
    }

    #[test]
    fn procedural_3d_cat_parts_have_finite_coords_unit_normals_pear_proportions_and_fit_vertex_budget(
    ) {
        let static_mesh = build_static_cat_mesh_3d();
        let static_ranges = [
            ("body", static_mesh.body),
            ("ear_left", static_mesh.ear_left),
            ("ear_right", static_mesh.ear_right),
            ("eye_left", static_mesh.eye_left),
            ("eye_right", static_mesh.eye_right),
            ("blush_left", static_mesh.blush_left),
            ("blush_right", static_mesh.blush_right),
            ("nose", static_mesh.nose),
            ("whiskers", static_mesh.whiskers),
            ("blep_tongue", static_mesh.blep_tongue),
            ("yawn_cavity", static_mesh.yawn_cavity),
            ("yawn_tongue", static_mesh.yawn_tongue),
            ("forepaw_unit", static_mesh.forepaw_unit),
            ("forepaw_toes", static_mesh.forepaw_toes),
            ("forepaw_pads", static_mesh.forepaw_pads),
            ("hindpaw_unit", static_mesh.hindpaw_unit),
            ("hindpaw_pads", static_mesh.hindpaw_pads),
            ("collar_strap", static_mesh.collar_strap),
            ("bell_body", static_mesh.bell_body),
            ("bell_loop", static_mesh.bell_loop),
            ("bell_slit", static_mesh.bell_slit),
            ("fish_plaque", static_mesh.fish_plaque),
            ("fish_ring", static_mesh.fish_ring),
            ("fish_detail", static_mesh.fish_detail),
        ];
        assert_mesh_buffer_topology_valid(
            "static_cat_mesh",
            &static_mesh.vertices,
            &static_mesh.indices,
            &static_ranges,
        );

        // Verify official pear-shaped chubby mochi proportions (`thigh/cheek ≈ 1.23`, neck `0.57`, ear `~19.7%`)
        let thigh_r = pear_radius_at_y(0.43);
        let cheek_r = pear_radius_at_y(1.50);
        let neck_r = pear_radius_at_y(COLLAR_Y);
        let ratio = thigh_r / cheek_r;
        assert!(
            (1.21..=1.25).contains(&ratio),
            "expected pear thigh/cheek ratio ~1.23 (0.80 / 0.65), got {ratio:.4} (thigh={thigh_r}, cheek={cheek_r})"
        );
        assert!(
            (0.55..=0.59).contains(&neck_r),
            "expected plush soft neck ~0.57, got {neck_r}"
        );
        let ear_span = EAR_PROFILE_CTRL.last().unwrap().1 - EAR_PROFILE_CTRL.first().unwrap().1;
        let ear_pct = ear_span / BODY_H;
        assert!(
            (0.185..=0.210).contains(&ear_pct),
            "expected shorter rounded ear ~19.7% of BODY_H, got {:.2}%",
            ear_pct * 100.0
        );

        // Verify dynamic tubes & total vertex budget across all 8 built-in breeds!
        let mut dyn_mesh = DynamicCatMesh3d::with_capacity();
        let mut seen_coat_signatures = Vec::new();

        for breed in all_breeds() {
            let mut pet = PetState::new(breed.id);
            pet.on_key_down("Enter", Some(PawSide::Right));
            pet.tick(0.03);
            let scene = RenderScene::Main(
                MainPetScene::new(pet)
                    .with_collar_color(CollarColor::Red)
                    .with_name_tag("小黑")
                    .with_name_tag_material(NameTagMaterial::Gold),
            );
            let frame = evaluate_cat_frame_3d(&scene, 315.0 / 330.0);
            update_dynamic_cat_mesh_3d(&frame, &mut dyn_mesh);

            let dyn_ranges = [
                ("arm_left", dyn_mesh.arm_left),
                ("arm_right", dyn_mesh.arm_right),
                ("tail", dyn_mesh.tail),
                ("closed_mouth", dyn_mesh.closed_mouth),
                ("eyebrow_left", dyn_mesh.eyebrow_left),
                ("eyebrow_right", dyn_mesh.eyebrow_right),
            ];
            assert_mesh_buffer_topology_valid(
                breed.id,
                &dyn_mesh.vertices,
                &dyn_mesh.indices,
                &dyn_ranges,
            );

            let total_cat_vertices =
                static_mesh.logical_cat_static_vertices + dyn_mesh.vertex_count();
            assert!(
                (MIN_CAT_VERTEX_BUDGET..=MAX_CAT_VERTEX_BUDGET).contains(&total_cat_vertices),
                "breed {} total 3D cat vertices {} outside 4.5k..=8.2k budget (static={}, dynamic={})",
                breed.id,
                total_cat_vertices,
                static_mesh.logical_cat_static_vertices,
                dyn_mesh.vertex_count()
            );

            let sig = (
                frame.breed_style.fur,
                frame.breed_style.eye_top,
                frame.breed_style.flags_a,
                frame.breed_style.flags_b,
                frame.breed_style.plush,
            );
            assert!(
                !seen_coat_signatures.contains(&sig),
                "breed {} must have a distinct 3D fur & eye shader signature",
                breed.id
            );
            seen_coat_signatures.push(sig);
        }
    }

    #[test]
    fn cat_pose_drives_3d_bongocat_paw_tap_swan_neck_tail_fish_pendulum_and_wardrobe_anchors() {
        let mut dyn_mesh = DynamicCatMesh3d::with_capacity();

        // 1. Idle rest pose projects cleanly inside transparent corner bounds of `315 x 330`
        let idle_pet = PetState::new("calico");
        let idle_scene = RenderScene::Main(
            MainPetScene::new(idle_pet.clone())
                .with_collar_color(CollarColor::Pink)
                .with_name_tag("三花")
                .with_name_tag_material(NameTagMaterial::Rose),
        );
        let idle_frame = evaluate_cat_frame_3d(&idle_scene, 315.0 / 330.0);
        update_dynamic_cat_mesh_3d(&idle_frame, &mut dyn_mesh);
        assert!(idle_frame.show_collar && idle_frame.show_bell && idle_frame.show_fish_tag);

        let body_mvp = mat4_mul(idle_frame.view_proj, idle_frame.anchors.cat_root);
        let crown_clip = mat4_mul_point(body_mvp, [0.0, BODY_H, 0.0]);
        let base_clip = mat4_mul_point(body_mvp, [0.0, 0.0, 0.45]);
        let crown_ndc_y = crown_clip[1] / crown_clip[3];
        let base_ndc_y = base_clip[1] / base_clip[3];
        assert!(
            crown_ndc_y > 0.45 && crown_ndc_y < 0.72,
            "crown_ndc_y={crown_ndc_y}"
        );
        assert!(
            base_ndc_y > -0.50 && base_ndc_y < -0.25,
            "base_ndc_y={base_ndc_y}"
        );

        // 2. BongoCat 3-phase vertical strike: wind-up raise -> firm slap contact -> key release rebound hover
        //    (In default cat-facing keyboard orientation, human left-hand "KeyF" maps to viewer-right paw!)
        let mut tap_pet = idle_pet.clone();
        tap_pet.on_key_down("KeyF", Some(PawSide::Left));
        tap_pet.tick(0.02); // Phase 1: 举手 raise
        let raise_frame = evaluate_cat_frame_3d(&RenderScene::main(tap_pet.clone()), 315.0 / 330.0);
        tap_pet.tick(0.06); // Phase 2: 按键 firm keycap slap
        let slap_frame = evaluate_cat_frame_3d(&RenderScene::main(tap_pet.clone()), 315.0 / 330.0);
        tap_pet.on_key_up("KeyF");
        tap_pet.tick(0.10); // Phase 3: 抬手 rebound lift after key release
        let rebound_frame = evaluate_cat_frame_3d(&RenderScene::main(tap_pet), 315.0 / 330.0);

        assert!(
            raise_frame.forepaw_right_world[1] > slap_frame.forepaw_right_world[1] + 0.16,
            "expected clear 3D vertical paw drop from raise ({:.3}) to slap ({:.3})",
            raise_frame.forepaw_right_world[1],
            slap_frame.forepaw_right_world[1]
        );
        assert!(
            rebound_frame.forepaw_right_world[1] > slap_frame.forepaw_right_world[1] + 0.12,
            "expected clear 3D vertical rebound from slap ({:.3}) to hover ({:.3})",
            slap_frame.forepaw_right_world[1],
            rebound_frame.forepaw_right_world[1]
        );

        // 3a. Near-right tail key ("Space", viewer-right end in Cat orientation): high 5-point swan-neck arch!
        let mut swan_pet = idle_pet.clone();
        swan_pet.on_key_down("Space", None);
        for _ in 0..8 {
            swan_pet.tick(1.0 / 30.0);
        }
        let swan_frame = evaluate_cat_frame_3d(&RenderScene::main(swan_pet), 315.0 / 330.0);
        let idle_tail_tip = idle_frame.tail_ctrl_world[5];
        let swan_tail_tip = swan_frame.tail_ctrl_world[5];
        assert!(
            swan_tail_tip[2] > 0.80 && idle_tail_tip[2] < 0.10,
            "expected swan-neck tail tip to reach forward onto 3D keyboard (+Z > 0.80), got active={swan_tail_tip:?} vs idle={idle_tail_tip:?}"
        );
        assert!(
            swan_frame.tail_ctrl_world[3][1] > swan_tail_tip[1] + 0.35,
            "expected graceful high swan-neck arch above keycap, got mid={:?} tip={:?}",
            swan_frame.tail_ctrl_world[3],
            swan_tail_tip
        );

        // 3b. Far-left tail key ("Enter", viewer-left in Cat orientation): smooth low hip-wrap sweep!
        let mut wrap_pet = idle_pet.clone();
        wrap_pet.on_key_down("Enter", None);
        for _ in 0..8 {
            wrap_pet.tick(1.0 / 30.0);
        }
        let wrap_frame = evaluate_cat_frame_3d(&RenderScene::main(wrap_pet), 315.0 / 330.0);
        let wrap_tail_tip = wrap_frame.tail_ctrl_world[5];
        assert!(
            wrap_tail_tip[0] < -0.25 && wrap_tail_tip[2] > 0.85,
            "expected hip-wrap tail tip to sweep across onto viewer-left Enter key, got {wrap_tail_tip:?}"
        );

        // 4. Wardrobe `CatAnchors3d` sanity: orthonormal rotation columns, finite translations,
        //    strictly ordered heights `head_top.y > face.y > neck.y`, and deterministic tracking under head tilt / mouse lean!
        let rest_anchors = cat_anchors_from_pose(&idle_pet.pose());
        let top_y = rest_anchors.head_top[13];
        let face_y = rest_anchors.face[13];
        let neck_y = rest_anchors.neck[13];
        assert!(
            top_y > face_y + 0.25 && face_y > neck_y + 0.20,
            "expected head_top.y ({top_y}) > face.y ({face_y}) > neck.y ({neck_y})"
        );
        assert!(
            rest_anchors.face[14] > rest_anchors.head_top[14] + 0.40,
            "face anchor must sit on front nose bridge (+Z) ahead of crown center"
        );
        for (slot_name, m) in [
            ("head_top", rest_anchors.head_top),
            ("face", rest_anchors.face),
            ("neck", rest_anchors.neck),
        ] {
            for val in m {
                assert!(val.is_finite(), "{slot_name} contains non-finite value");
            }
            let c0 = [m[0], m[1], m[2]];
            let c1 = [m[4], m[5], m[6]];
            let c2 = [m[8], m[9], m[10]];
            assert!((length3(c0) - 1.0).abs() < 0.05, "{slot_name} col0 len");
            assert!((length3(c1) - 1.0).abs() < 0.05, "{slot_name} col1 len");
            assert!((length3(c2) - 1.0).abs() < 0.05, "{slot_name} col2 len");
            assert!(dot3(c0, c1).abs() < 1e-4, "{slot_name} col0.col1");
            assert!(dot3(c1, c2).abs() < 1e-4, "{slot_name} col1.col2");
        }

        // Mouse-follow lean & nose-boop move anchors and fish pendulum deterministically
        let mut lean_pet = idle_pet;
        lean_pet.on_mouse_move(0.15, 0.40);
        lean_pet.trigger_click_reaction(ClickTarget::Nose);
        for _ in 0..10 {
            lean_pet.tick(1.0 / 30.0);
        }
        let lean_anchors = cat_anchors_from_pose(&lean_pet.pose());
        assert!(
            lean_anchors.head_top[12] < rest_anchors.head_top[12] - 0.12,
            "expected mouse-follow lean to shift head_top anchor smoothly toward mouse (-X)"
        );
        let lean_scene = RenderScene::Main(
            MainPetScene::new(lean_pet)
                .with_collar_color(CollarColor::Red)
                .with_name_tag("三花"),
        );
        let lean_frame = evaluate_cat_frame_3d(&lean_scene, 315.0 / 330.0);
        assert!(
            lean_frame.eye_expr_a_left[2] > 0.3,
            "expected boop expression in 3D eye"
        );
        assert_ne!(
            lean_frame.fish_tag_model, idle_frame.fish_tag_model,
            "fish pendulum name tag matrix must swing dynamically with CatPose"
        );
    }

    #[test]
    fn engraved_fish_tag_textures_uvs_and_glint_cover_ascii_cjk_and_all_7_materials() {
        use crate::egl3d::fish_tag::{
            fish_tag_is_dark_face, rasterize_engraved_fish_tag_rgba8, FISH_TAG_TEX_HEIGHT,
            FISH_TAG_TEX_WIDTH,
        };
        use crate::text::TextEngine;

        let mut sys_fonts = TextEngine::new();
        let mut headless_fonts = TextEngine::new_headless_empty();

        // 1. Both system-font and zero-font headless engines produce valid opaque 256x144 RGBA8 plates
        //    with distinct pixels across ASCII ("Mochi") and CJK ("小黑", "糯米团") and all 7 materials!
        for engine in [&mut sys_fonts, &mut headless_fonts] {
            let ascii_silver =
                rasterize_engraved_fish_tag_rgba8(engine, "Mochi", NameTagMaterial::Silver);
            let cjk_silver =
                rasterize_engraved_fish_tag_rgba8(engine, "小黑", NameTagMaterial::Silver);
            let cjk2_gold =
                rasterize_engraved_fish_tag_rgba8(engine, "糯米团", NameTagMaterial::Gold);

            for img in [&ascii_silver, &cjk_silver, &cjk2_gold] {
                assert_eq!(img.width, FISH_TAG_TEX_WIDTH);
                assert_eq!(img.height, FISH_TAG_TEX_HEIGHT);
                assert_eq!(
                    img.rgba8.len(),
                    (FISH_TAG_TEX_WIDTH * FISH_TAG_TEX_HEIGHT * 4) as usize
                );
                assert!(
                    img.rgba8.as_chunks::<4>().0.iter().all(|px| px[3] == 255),
                    "engraved fish tag plate texture must be 100% opaque RGBA8"
                );
            }
            assert_ne!(
                ascii_silver.rgba8, cjk_silver.rgba8,
                "ASCII and CJK inscriptions must rasterize distinct engraved glyph pixels"
            );
            assert_ne!(cjk_silver.rgba8, cjk2_gold.rgba8);

            let all_materials = [
                NameTagMaterial::Silver,
                NameTagMaterial::Gold,
                NameTagMaterial::Rose,
                NameTagMaterial::Cobalt,
                NameTagMaterial::Obsidian,
                NameTagMaterial::Cream,
                NameTagMaterial::Crimson,
            ];
            let mut material_plates = Vec::with_capacity(all_materials.len());
            for mat in all_materials {
                let img = rasterize_engraved_fish_tag_rgba8(engine, "Kuro小黑", mat);
                assert_eq!(img.is_dark_face, fish_tag_is_dark_face(mat));
                for (prev_mat, prev_rgba) in &material_plates {
                    assert_ne!(
                        &img.rgba8, prev_rgba,
                        "fish tag material {mat:?} must differ visually from {prev_mat:?}"
                    );
                }
                material_plates.push((mat, img.rgba8));
            }
        }

        // 2. Verify StaticCatMesh3d::fish_plaque carries normalized [0..=1] UVs + mask=1.0 on front/back
        //    faces and mask=0.0 on extruded metallic rim faces!
        let static_mesh = build_static_cat_mesh_3d();
        let plaque = static_mesh.fish_plaque;
        let mut front_uv_verts = 0_usize;
        let mut back_uv_verts = 0_usize;
        let mut rim_verts = 0_usize;
        let mut u_min = 1.0_f32;
        let mut u_max = 0.0_f32;
        let mut v_min = 1.0_f32;
        let mut v_max = 0.0_f32;

        for v_idx in plaque.first_vertex..(plaque.first_vertex + plaque.vertex_count) {
            let base = v_idx * CAT_VERTEX_FLOATS;
            let px = static_mesh.vertices[base];
            let nz = static_mesh.vertices[base + 5];
            let u = static_mesh.vertices[base + 6];
            let v = static_mesh.vertices[base + 7];
            let mask = static_mesh.vertices[base + 8];
            if mask > 0.5 {
                assert!(
                    (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v),
                    "fish_plaque UV out of [0, 1]: ({u}, {v})"
                );
                let plaque_sx = 0.40_f32 / 0.54_f32;
                let expected_u =
                    ((px - (-0.270 * plaque_sx)) / (0.545 * plaque_sx)).clamp(0.0, 1.0);
                assert!(
                    (u - expected_u).abs() < 1e-4,
                    "expected front/back fish plaque U={expected_u} for x={px} (nz={nz}), got {u}"
                );
                u_min = u_min.min(u);
                u_max = u_max.max(u);
                v_min = v_min.min(v);
                v_max = v_max.max(v);
                if nz > 0.5 {
                    front_uv_verts += 1;
                } else if nz < -0.5 {
                    back_uv_verts += 1;
                }
            } else {
                rim_verts += 1;
            }
        }
        assert!(front_uv_verts >= 40 && back_uv_verts >= 40 && rim_verts >= 80);
        assert!(
            u_min < 0.05 && u_max > 0.95 && v_min < 0.05 && v_max > 0.95,
            "fish_plaque UVs must span full plaque bounds: u=[{u_min}, {u_max}], v=[{v_min}, {v_max}]"
        );

        // 3. Verify diagonal glint sweeps smoothly across elapsed time & pendulum swing
        let g0 = evaluate_fish_tag_glint(0.0, 0.0);
        let g1 = evaluate_fish_tag_glint(0.75, 0.12);
        let g_nan = evaluate_fish_tag_glint(f32::NAN, f32::INFINITY);
        assert!(g0.is_finite() && g1.is_finite() && g_nan.is_finite());
        assert!(
            (g0 - g1).abs() > 0.15,
            "expected glint sweep to advance across time, got g0={g0}, g1={g1}"
        );
    }

    #[test]
    fn plush_shells_mesh_topology_face_clearing_and_fluffy_breed_activation() {
        use crate::renderer::GuestPetScene;
        use kurocat_core::{all_breeds, is_fluffy_plush_breed, GuestPetState};

        let shells = build_plush_shells_mesh_3d();
        let total_verts = shells.vertex_count();
        assert!(
            total_verts > 2_000 && total_verts <= u16::MAX as usize,
            "unexpected PlushShells vertex count: {total_verts}"
        );
        assert_eq!(shells.indices.len() % 3, 0);

        // 1. Finite vertices, unit normals, and valid non-degenerate triangle indices across all 10 shell layers
        for v_idx in 0..total_verts {
            let base = v_idx * CAT_VERTEX_FLOATS;
            let slice = &shells.vertices[base..base + CAT_VERTEX_FLOATS];
            assert!(
                slice.iter().all(|v| v.is_finite()),
                "non-finite PlushShells vertex {v_idx}: {slice:?}"
            );
            let nrm = [slice[3], slice[4], slice[5]];
            let n_len = length3(nrm);
            assert!(
                (n_len - 1.0).abs() < 1e-3,
                "non-unit PlushShells normal at {v_idx}: len={n_len}"
            );
            let mask = slice[9];
            assert!((0.0..=1.35).contains(&mask), "invalid fluff_mask={mask}");
        }

        let all_ranges = [
            shells.body_shells[0],
            shells.body_shells[1],
            shells.body_shells[2],
            shells.body_shells[3],
            shells.ear_left_shells[0],
            shells.ear_left_shells[1],
            shells.ear_left_shells[2],
            shells.ear_right_shells[0],
            shells.ear_right_shells[1],
            shells.ear_right_shells[2],
        ];
        for (layer_idx, range) in all_ranges.into_iter().enumerate() {
            assert!(
                range.index_count > 0 && range.index_count % 3 == 0,
                "empty/unaligned shell range {layer_idx}: {range:?}"
            );
            let start = range.first_index as usize;
            let end = start + range.index_count as usize;
            for tri in shells.indices[start..end].as_chunks::<3>().0 {
                let (a, b, c) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
                assert!(a < total_verts && b < total_verts && c < total_verts);
                assert!(a != b && b != c && a != c);
            }
        }

        // Progressive outward extrusion along normals across the 4 body shell layers
        assert_eq!(
            shells.body_shells[0].vertex_count,
            shells.body_shells[3].vertex_count
        );
        let mut max_inner_disp = 0.0_f32;
        let mut max_outer_disp = 0.0_f32;
        for local_i in 0..shells.body_shells[0].vertex_count {
            let b0 = (shells.body_shells[0].first_vertex + local_i) * CAT_VERTEX_FLOATS;
            let b3 = (shells.body_shells[3].first_vertex + local_i) * CAT_VERTEX_FLOATS;
            let p0 = [
                shells.vertices[b0],
                shells.vertices[b0 + 1],
                shells.vertices[b0 + 2],
            ];
            let r0 = [
                shells.vertices[b0 + 6],
                shells.vertices[b0 + 7],
                shells.vertices[b0 + 8],
            ];
            let p3 = [
                shells.vertices[b3],
                shells.vertices[b3 + 1],
                shells.vertices[b3 + 2],
            ];
            max_inner_disp = max_inner_disp.max(length3(sub3(p0, r0)));
            max_outer_disp = max_outer_disp.max(length3(sub3(p3, r0)));
        }
        assert!(
            max_outer_disp > max_inner_disp * 3.2 && max_inner_disp > 0.008,
            "outer PlushShells layer must extrude further than inner layer: inner={max_inner_disp}, outer={max_outer_disp}"
        );

        // 2. Face-area clearing: eyes, nose, mouth/blep, and cheek blush centers MUST have mask == 0.0!
        for (label, pt) in [
            ("eye_left", [-0.23, HEAD_CY + 0.09, 0.45]),
            ("eye_right", [0.23, HEAD_CY + 0.09, 0.45]),
            ("nose", [0.0, HEAD_CY - 0.042, 0.48]),
            ("mouth_blep", [0.0, HEAD_CY - 0.082, 0.47]),
            ("blush_left", [-0.33, HEAD_CY - 0.04, 0.38]),
            ("blush_right", [0.33, HEAD_CY - 0.04, 0.38]),
        ] {
            let m = evaluate_body_plush_fluff_mask(pt);
            assert_eq!(
                m, 0.0,
                "PlushShells face clearing MUST zero fluff_mask at {label} ({pt:?}), got {m}"
            );
        }
        assert!(
            evaluate_body_plush_fluff_mask([0.0, 0.65, -0.55]) > 0.85,
            "back/torso fluff mask must remain full strength"
        );
        assert!(
            evaluate_ear_plush_fluff_mask([0.0, 0.14, -0.08]) > 0.60,
            "outer ear back fluff mask must be active"
        );

        // 3. Default activation ONLY for fluffy breeds (`gray`, `ragdoll`, `white`) and ZERO draw cost when disabled!
        for breed in all_breeds() {
            let expect_fluffy = matches!(breed.id, "gray" | "ragdoll" | "white");
            assert_eq!(is_fluffy_plush_breed(breed.id), expect_fluffy);

            let on_main = RenderScene::Main(
                MainPetScene::new(PetState::new(breed.id)).with_plush_fur_3d(true),
            );
            let off_main = RenderScene::Main(
                MainPetScene::new(PetState::new(breed.id)).with_plush_fur_3d(false),
            );
            let f_on = evaluate_cat_frame_3d(&on_main, 315.0 / 330.0);
            let f_off = evaluate_cat_frame_3d(&off_main, 315.0 / 330.0);

            if expect_fluffy {
                assert!(
                    f_on.plush_shells_active
                        && f_on.plush_shell_draw_calls == 10
                        && f_on.plush_shell_amount > 0.4,
                    "fluffy breed `{}` must activate 10 PlushShells layers by default",
                    breed.id
                );
            } else {
                assert!(
                    !f_on.plush_shells_active && f_on.plush_shell_draw_calls == 0,
                    "smooth breed `{}` must incur 0 PlushShells draw calls",
                    breed.id
                );
            }
            assert!(
                !f_off.plush_shells_active
                    && f_off.plush_shell_draw_calls == 0
                    && f_off.plush_shell_amount == 0.0,
                "disabling plush_fur_3d on `{}` must drop PlushShells to 0 draw calls",
                breed.id
            );

            // Guest scene parity
            let g_on = RenderScene::Guest(
                GuestPetScene::new(GuestPetState::new("KC-7K9M3P2", "Guest", breed.id, false))
                    .with_plush_fur_3d(true),
            );
            let g_off = RenderScene::Guest(
                GuestPetScene::new(GuestPetState::new("KC-7K9M3P2", "Guest", breed.id, false))
                    .with_plush_fur_3d(false),
            );
            assert_eq!(
                evaluate_cat_frame_3d(&g_on, 1.0).plush_shells_active,
                expect_fluffy
            );
            assert_eq!(evaluate_cat_frame_3d(&g_off, 1.0).plush_shell_draw_calls, 0);
        }
    }

    #[test]
    fn breed_and_pose_driven_3d_paw_pads_eyebrows_blep_eyeliner_and_heterochromia() {
        use kurocat_core::{all_breeds, ClickTarget, PetExpression};

        let static_mesh = build_static_cat_mesh_3d();
        assert!(static_mesh.forepaw_pads.index_count >= 120);
        assert!(static_mesh.hindpaw_pads.index_count >= 120);
        assert!(static_mesh.blep_tongue.index_count >= 90);

        // 1. All 8 built-in breeds carry valid paw-pad tints, subtle eyeliner, eyebrows,
        //    and Snow White (`white`) exhibits odd-eyed sapphire-blue / golden-amber heterochromia!
        for breed in all_breeds() {
            let style = resolve_breed_3d_style(breed.id);
            assert!(
                style.paw_pad_rgb.iter().all(|&c| (0.05..=1.0).contains(&c)),
                "invalid paw_pad_rgb for `{}`: {:?}",
                breed.id,
                style.paw_pad_rgb
            );
            assert!(
                (0.10..=0.80).contains(&style.eyeliner_amt),
                "expected subtle breed eyeliner on `{}`, got {}",
                breed.id,
                style.eyeliner_amt
            );
            assert!(
                (0.25..=0.85).contains(&style.eyebrow_alpha),
                "expected subtle eyebrow alpha on `{}`, got {}",
                breed.id,
                style.eyebrow_alpha
            );

            if breed.id == "white" {
                assert_ne!(
                    style.eye_top, style.right_eye_top,
                    "Snow White (`white`) must exhibit odd-eyed heterochromia"
                );
                assert!(
                    style.eye_top[2] > style.eye_top[0]
                        && style.right_eye_top[0] > style.right_eye_top[2],
                    "expected sapphire-blue left iris and golden-amber right iris on `white`"
                );
            } else {
                assert_eq!(
                    style.eye_top, style.right_eye_top,
                    "symmetric breed `{}` should share left/right iris palette",
                    breed.id
                );
            }
        }
        // Light-coat ragdoll pink toe beans vs dark-coat black cat dusty charcoal/rose toe beans
        let ragdoll_pads = resolve_breed_3d_style("ragdoll").paw_pad_rgb;
        let black_pads = resolve_breed_3d_style("black").paw_pad_rgb;
        assert!(
            ragdoll_pads[0] > black_pads[0] + 0.30,
            "pink ragdoll toe beans ({ragdoll_pads:?}) must be brighter than black cat dusty pads ({black_pads:?})"
        );

        // 2. Pose-driven 3D eyebrows respond to Surprised (raised), Angry (furrowed), Happy (arched), and Sleepy
        let mut dyn_neutral = DynamicCatMesh3d::with_capacity();
        let mut dyn_surprised = DynamicCatMesh3d::with_capacity();
        let mut dyn_angry = DynamicCatMesh3d::with_capacity();

        let neutral_pet = PetState::new("calico");
        let mut surprised_pet = PetState::new("calico");
        surprised_pet.set_expression(PetExpression::Surprised);
        let mut angry_pet = PetState::new("calico");
        angry_pet.set_expression(PetExpression::Angry);

        let f_neutral = evaluate_cat_frame_3d(&RenderScene::main(neutral_pet), 1.0);
        let f_surprised = evaluate_cat_frame_3d(&RenderScene::main(surprised_pet), 1.0);
        let f_angry = evaluate_cat_frame_3d(&RenderScene::main(angry_pet), 1.0);

        assert!(
            f_surprised.brow_raise > f_neutral.brow_raise + 0.015,
            "Surprised expression must raise 3D eyebrows"
        );
        assert!(
            f_angry.brow_furrow > 0.70 && f_neutral.brow_furrow < 0.05,
            "Angry expression must furrow 3D eyebrows"
        );

        update_dynamic_cat_mesh_3d(&f_neutral, &mut dyn_neutral);
        update_dynamic_cat_mesh_3d(&f_surprised, &mut dyn_surprised);
        update_dynamic_cat_mesh_3d(&f_angry, &mut dyn_angry);
        assert!(
            dyn_neutral.eyebrow_left.index_count > 0 && dyn_neutral.eyebrow_right.index_count > 0
        );
        let total_cat_verts = static_mesh.logical_cat_static_vertices + dyn_neutral.vertex_count();
        assert!(
            (MIN_CAT_VERTEX_BUDGET..=MAX_CAT_VERTEX_BUDGET).contains(&total_cat_verts),
            "base 3D cat vertex count {total_cat_verts} outside [{MIN_CAT_VERTEX_BUDGET}, {MAX_CAT_VERTEX_BUDGET}]"
        );
        let brow_start = dyn_neutral.eyebrow_left.first_vertex * CAT_VERTEX_FLOATS;
        let brow_end = (dyn_neutral.eyebrow_right.first_vertex
            + dyn_neutral.eyebrow_right.vertex_count)
            * CAT_VERTEX_FLOATS;
        assert_ne!(
            &dyn_neutral.vertices[brow_start..brow_end],
            &dyn_surprised.vertices[brow_start..brow_end]
        );
        assert_ne!(
            &dyn_neutral.vertices[brow_start..brow_end],
            &dyn_angry.vertices[brow_start..brow_end]
        );

        // 3. Playful `blep` tongue activates on chin-scratch / playful Wink and suppresses to 0.0 during open yowl!
        assert_eq!(f_neutral.blep_amount, 0.0);
        let mut petted = PetState::new("ragdoll");
        petted.trigger_click_reaction(ClickTarget::Chin);
        petted.tick(0.18);
        let f_blep = evaluate_cat_frame_3d(&RenderScene::main(petted.clone()), 1.0);
        assert!(
            f_blep.blep_amount > 0.5 && f_blep.open_mouth_amount == 0.0,
            "chin petting must trigger playful 3D blep tongue, got blep={}",
            f_blep.blep_amount
        );

        petted.trigger_click_reaction(ClickTarget::Tail);
        petted.tick(0.05);
        let f_yowl = evaluate_cat_frame_3d(&RenderScene::main(petted), 1.0);
        assert!(
            f_yowl.open_mouth_amount > 0.3 && f_yowl.blep_amount == 0.0,
            "open tail-yowl mouth must strictly suppress blep_amount to 0.0"
        );
    }

    #[test]
    fn dynamic_ear_tuck_lowers_and_folds_3d_ears_under_crown_hats_and_headset_across_all_poses_and_guest(
    ) {
        use crate::egl3d::mesh::mat4_upper3x3_determinant;
        use crate::renderer::GuestPetScene;
        use kurocat_core::{ClickTarget, GuestPetState, WardrobeSlot, WardrobeState};

        let ear_tip_local = [0.0_f32, 0.340, 0.0];
        let plush_tip_local = [0.0_f32, 0.340 + BASE_PLUSH_SHELL_THICKNESS * 0.85, 0.0];

        let base_pet = PetState::new("gray"); // fluffy British Shorthair with active PlushShells!
        let bare_frame = evaluate_cat_frame_3d(
            &RenderScene::Main(MainPetScene::new(base_pet.clone()).with_plush_fur_3d(true)),
            315.0 / 330.0,
        );
        assert!(bare_frame.plush_shells_active);
        assert_eq!(bare_frame.ear_tuck, EarTuckProfile::NEUTRAL);

        let bare_left_tip = mat4_transform_point3(bare_frame.ear_left_model, ear_tip_local);
        let bare_right_tip = mat4_transform_point3(bare_frame.ear_right_model, ear_tip_local);
        let crown_y = mat4_transform_point3(bare_frame.anchors.head_top, [0.0, 0.0, 0.0])[1];
        assert!(
            bare_left_tip[1] > crown_y + 0.14 && bare_right_tip[1] > crown_y + 0.14,
            "untucked ears should stand upright above crown anchor ({} vs {crown_y})",
            bare_left_tip[1]
        );

        // 1. Open accessories (`halo`, `sprout`, `fish-clip`, face/neck items) preserve exact upright ear matrices!
        for (slot, open_id) in [
            (WardrobeSlot::HeadTop, "halo"),
            (WardrobeSlot::HeadTop, "sprout"),
            (WardrobeSlot::HeadTop, "fish-clip"),
            (WardrobeSlot::Face, "pixel-shades"),
            (WardrobeSlot::Face, "round-glasses"),
            (WardrobeSlot::Face, "heart-blush"),
            (WardrobeSlot::Neck, "red-bowtie"),
        ] {
            let mut ws = WardrobeState::default();
            assert!(ws.equip_slot(slot, Some(open_id.to_string())));
            let open_frame = evaluate_cat_frame_3d(
                &RenderScene::Main(
                    MainPetScene::new(base_pet.clone())
                        .with_plush_fur_3d(true)
                        .with_wardrobe(ws),
                ),
                315.0 / 330.0,
            );
            assert_eq!(open_frame.ear_tuck.amount, 0.0);
            assert_eq!(open_frame.ear_left_model, bare_frame.ear_left_model);
            assert_eq!(open_frame.ear_right_model, bare_frame.ear_right_model);
        }

        // 2. All 5 full-crown hats, `headset`, and combined hat+`headset` tuck both base ears and PlushShells
        //    cleanly underneath the crown brim with bounded, finite, non-inverted transforms!
        let mut loadouts: Vec<(&str, WardrobeState)> = Vec::new();
        for hat_id in ["witch-hat", "beret", "straw-hat", "chef-hat", "bucket-hat"] {
            let mut ws = WardrobeState::default();
            ws.equip_slot(WardrobeSlot::HeadTop, Some(hat_id.to_string()));
            loadouts.push((hat_id, ws));
        }
        let mut hs_ws = WardrobeState::default();
        hs_ws.set_headset_enabled(true);
        loadouts.push(("headset", hs_ws));

        let mut combo_ws = WardrobeState::default();
        combo_ws.equip_slot(WardrobeSlot::HeadTop, Some("bucket-hat".to_string()));
        combo_ws.set_headset_enabled(true);
        loadouts.push(("bucket-hat+headset", combo_ws));

        for (label, ws) in &loadouts {
            let tucked = evaluate_cat_frame_3d(
                &RenderScene::Main(
                    MainPetScene::new(base_pet.clone())
                        .with_plush_fur_3d(true)
                        .with_wardrobe(ws.clone()),
                ),
                315.0 / 330.0,
            );
            assert!(tucked.ear_tuck.amount > 0.60 && tucked.ear_tuck.amount <= 1.0);
            assert!(tucked.plush_shells_active);

            for m in [tucked.ear_left_model, tucked.ear_right_model] {
                assert!(m.iter().all(|v| v.is_finite()));
                let det = mat4_upper3x3_determinant(m);
                assert!(
                    (0.55..=1.20).contains(&det),
                    "expected non-inverted positive ear determinant for `{label}`, got {det}"
                );
            }

            let left_tip = mat4_transform_point3(tucked.ear_left_model, ear_tip_local);
            let right_tip = mat4_transform_point3(tucked.ear_right_model, ear_tip_local);
            let left_plush_tip = mat4_transform_point3(tucked.ear_left_model, plush_tip_local);
            let right_plush_tip = mat4_transform_point3(tucked.ear_right_model, plush_tip_local);

            // Ear tips tuck substantially lower (sitting beneath crown / headband) and subtly inward + forward
            assert!(
                left_tip[1] < bare_left_tip[1] - 0.14 && right_tip[1] < bare_right_tip[1] - 0.14,
                "`{label}` must tuck ear tips significantly downward ({} vs {})",
                left_tip[1],
                bare_left_tip[1]
            );
            assert!(
                left_plush_tip[1] < bare_left_tip[1] - 0.10
                    && right_plush_tip[1] < bare_right_tip[1] - 0.10,
                "`{label}` must also tuck outer PlushShells ear tips downward"
            );
            let head_cx = MAIN_CAT_WORLD_X;
            assert!(
                (left_tip[0] - head_cx).abs() < (bare_left_tip[0] - head_cx).abs()
                    && (right_tip[0] - head_cx).abs() < (bare_right_tip[0] - head_cx).abs(),
                "`{label}` must tuck ear tips subtly inward toward crown centerline"
            );
        }

        // 3. Bounded & non-inverted across all extreme `CatPose` states (petting, scruff-drag, angry, sleepy, ear-twitch)
        let mut max_ws = WardrobeState::default();
        max_ws.equip_slot(WardrobeSlot::HeadTop, Some("witch-hat".to_string()));
        max_ws.set_headset_enabled(true);

        let mut pet_head = base_pet.clone();
        pet_head.trigger_click_reaction(ClickTarget::Head);
        pet_head.tick(0.08);

        let mut pet_scruff = base_pet.clone();
        pet_scruff.on_drag_start();
        for _ in 0..5 {
            pet_scruff.on_drag_move(1200.0, -400.0);
            pet_scruff.tick(0.03);
        }

        let mut pet_angry = base_pet.clone();
        pet_angry.set_expression(PetExpression::Angry);
        pet_angry.trigger_click_reaction(ClickTarget::Tail);
        pet_angry.tick(0.06);

        let mut pet_sleep = base_pet.clone();
        for _ in 0..350 {
            pet_sleep.tick(0.1);
        }

        for (pose_name, p_state) in [
            ("head_pet", pet_head),
            ("scruff_drag", pet_scruff),
            ("angry_yowl", pet_angry),
            ("deep_sleep", pet_sleep),
        ] {
            let f = evaluate_cat_frame_3d(
                &RenderScene::Main(
                    MainPetScene::new(p_state)
                        .with_plush_fur_3d(true)
                        .with_wardrobe(max_ws.clone()),
                ),
                315.0 / 330.0,
            );
            for (ear_label, m) in [("left", f.ear_left_model), ("right", f.ear_right_model)] {
                assert!(
                    m.iter().all(|v| v.is_finite()),
                    "non-finite {ear_label} ear matrix in `{pose_name}`"
                );
                let det = mat4_upper3x3_determinant(m);
                assert!(
                    (0.55..=1.20).contains(&det),
                    "inverted or out-of-bounds {ear_label} ear determinant {det} in `{pose_name}`"
                );
            }
        }

        // 4. Visiting Guest 3D cat wearing synced full-crown hat or headset gets identical dynamic ear-tuck!
        let guest_bare = evaluate_cat_frame_3d(
            &RenderScene::Guest(GuestPetScene::new(GuestPetState::new(
                "KC-8M4P2Q9",
                "访客",
                "ragdoll",
                false,
            ))),
            315.0 / 330.0,
        );
        let mut guest_hat_ws = WardrobeState::default();
        guest_hat_ws.equip_slot(WardrobeSlot::HeadTop, Some("straw-hat".to_string()));
        let guest_hat = evaluate_cat_frame_3d(
            &RenderScene::Guest(
                GuestPetScene::new(GuestPetState::new("KC-8M4P2Q9", "访客", "ragdoll", false))
                    .with_wardrobe(guest_hat_ws),
            ),
            315.0 / 330.0,
        );
        assert_eq!(guest_bare.ear_tuck.amount, 0.0);
        assert!((guest_hat.ear_tuck.amount - 0.88).abs() < 1e-5);
        let g_bare_tip_y = mat4_transform_point3(guest_bare.ear_left_model, ear_tip_local)[1];
        let g_hat_tip_y = mat4_transform_point3(guest_hat.ear_left_model, ear_tip_local)[1];
        assert!(g_hat_tip_y < g_bare_tip_y - 0.14);
    }
}
