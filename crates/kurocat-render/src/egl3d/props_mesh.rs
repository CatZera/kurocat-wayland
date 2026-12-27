//! Procedural 3D desk peripherals (cat-facing & viewer-facing 65% mechanical keyboard, tapered
//! aluminum Magic Trackpad, wireless mouse, `pure` peripheral-free mode, soft contact shadows)
//! and all 6 visiting `CompanionProp`s (`Pure`, `Cushion`, `Keyboard`, `Book`, `Cafe`, `Scratcher`).

#![forbid(unsafe_code)]

use core::f32::consts::{PI, TAU};

use kurocat_core::keyboard::{
    resolve_65_key_spec, screen_oriented_key_bounds, Key65Spec, KeyAccent, KEYBOARD_KEYS_65,
    KEY_GRID_65_ROWS, KEY_GRID_65_UNITS,
};
use kurocat_core::{CatPose, CompanionProp, GuestPetState, KeyboardOrientation, PawSide};

use crate::renderer::{GuestPetScene, GuestTypingExt, MainPetScene, RenderScene};

use super::cat_mesh::{MeshRange, GUEST_CAT_WORLD_X, MAIN_CAT_WORLD_X};
use super::mesh::{
    add3, cross3, dot3, hex_rgb, lerp, lerp3, mat3_mul_vec3, mat4_transform_point3, mat4_trs_yxz,
    normal_mat3_from_mat4, normalize3, rgba_to_rgb_f32, scale3, sub3,
};

/// Interleaved `f32` count per 3D prop vertex (`pos.xyz`, `normal.xyz`, `color.rgba`, `spec`, `glow`).
pub const PROP_VERTEX_FLOATS: usize = 12;

/// World X center of the host pet's 3D 65% mechanical keyboard.
pub const MAIN_KEYBOARD_CENTER_X: f32 = 0.14;

/// World X center of a visiting guest pet's 3D 65% mechanical keyboard (`CompanionProp::Keyboard`).
pub const GUEST_KEYBOARD_CENTER_X: f32 = 0.02;

/// World Y desk clearance of the 3D 65% keyboard base.
pub const KEYBOARD_BASE_Y: f32 = 0.012;

/// World Z center of the 3D 65% keyboard.
pub const KEYBOARD_CENTER_Z: f32 = 1.08;

/// Ergonomic forward perspective tilt of the 3D keyboard `boardGroup` (radians).
pub const KEYBOARD_TILT_PITCH: f32 = 0.072;

/// Signature playful KuroCat desk cant of the 3D keyboard `boardGroup` (radians).
pub const KEYBOARD_TILT_YAW: f32 = -0.042;

/// 1U key pitch in 3D world units (`15.0U = 1.86` matrix width, `5 rows = 0.62` matrix depth).
pub const KEY_UNIT_3D: f32 = 0.124;

/// Outer sculpted chassis width (`15.0U + bezel`).
pub const CHASSIS_WIDTH_3D: f32 = KEY_GRID_65_UNITS * KEY_UNIT_3D + 0.12;

/// Outer sculpted chassis depth (`5.0U + bezel`).
pub const CHASSIS_DEPTH_3D: f32 = (KEY_GRID_65_ROWS as f32) * KEY_UNIT_3D + 0.11;

/// Base chassis height in `boardGroup` local space.
pub const CHASSIS_HEIGHT_3D: f32 = 0.072;

/// Recessed switch-plate height in `boardGroup` local space.
pub const SWITCH_PLATE_Y_3D: f32 = 0.071;

/// Unpressed keycap bottom Y in `boardGroup` local space.
pub const KEYCAP_BASE_Y_3D: f32 = 0.075;

/// Sculpted PBT keycap frustum height.
pub const KEYCAP_HEIGHT_3D: f32 = 0.045;

/// Maximum downward keycap travel when pressed or contacted by paw/tail.
pub const KEYCAP_PRESS_DEPTH_3D: f32 = 0.026;

/// Minimum paw/tail contact threshold (`> 0.35`) that physically depresses and illuminates a keycap.
pub const PAW_KEY_CONTACT_THRESHOLD: f32 = 0.35;

/// Viewer-left pointer peripheral home X coordinate.
pub const POINTER_HOME_X: f32 = -1.32;

/// Viewer-left pointer peripheral base Y coordinate.
pub const POINTER_BASE_Y: f32 = 0.010;

/// Viewer-left wireless mouse mat center Z coordinate.
pub const MOUSE_MAT_CENTER_Z: f32 = 1.06;

/// Tapered aluminum Magic Trackpad width (`160 : 114.9` aspect family).
pub const TRACKPAD_WIDTH_3D: f32 = 0.56;

/// Tapered aluminum Magic Trackpad depth.
pub const TRACKPAD_DEPTH_3D: f32 = 0.41;

/// Slim front wrist-edge height of the tapered Magic Trackpad wedge.
pub const TRACKPAD_LOW_H_3D: f32 = 0.015;

/// Elevated rear rail height of the tapered Magic Trackpad wedge.
pub const TRACKPAD_HIGH_H_3D: f32 = 0.044;

/// Frosted glass touch surface thickness atop the aluminum Magic Trackpad wedge.
pub const TRACKPAD_GLASS_H_3D: f32 = 0.005;

/// Active usable touch inset ratio on the Magic Trackpad glass.
pub const TRACKPAD_USABLE_RATIO: f32 = 0.72;

/// Ergonomic forward tilt of the viewer-left pointer peripheral pad.
pub const POINTER_TILT_PITCH: f32 = 0.058;

/// Gentle inward cant of the viewer-left pointer peripheral pad.
pub const POINTER_TILT_YAW: f32 = 0.052;

/// Inspectable per-keycap 3D layout & dynamic state entry for headless geometry tests.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KeycapLayoutEntry3d {
    pub id: &'static str,
    pub label: &'static str,
    pub accent: KeyAccent,
    pub screen_row: usize,
    pub screen_u_center: f32,
    pub local_center: [f32; 3],
    pub world_top_center: [f32; 3],
    pub press_depth: f32,
    pub glow: f32,
    pub top_rgb: [f32; 3],
    pub legend_rotated_180: bool,
    pub first_legend_stroke_local: Option<([f32; 2], [f32; 2])>,
}

/// Inspectable 3D Magic Trackpad / wireless mouse layout & orientation state for headless tests.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PointerLayout3d {
    pub trackpad_enabled: bool,
    pub orientation: KeyboardOrientation,
    pub world_target: [f32; 3],
    pub shell_center_world: [f32; 3],
    /// Height of the Magic Trackpad edge closest to the cat (`-Z`).
    pub wedge_cat_edge_height: f32,
    /// Height of the Magic Trackpad edge closest to the viewer (`+Z`).
    pub wedge_viewer_edge_height: f32,
    /// Local Z direction of the wireless mouse L/R buttons & scroll wheel (`+1` toward viewer in `"cat"` mode, `-1` in `"viewer"` mode).
    pub mouse_buttons_dir_z: f32,
    pub click_depression: f32,
}

/// Batched GPU-ready 3D prop vertex & index scratch buffer (`opaque_range` + premultiplied `alpha_range`).
#[derive(Debug, Clone, Default)]
pub struct PropsMeshBuffer3d {
    pub vertices: Vec<f32>,
    pub indices: Vec<u16>,
    pub opaque_range: MeshRange,
    pub alpha_range: MeshRange,
    pub has_keyboard: bool,
    pub has_pointer: bool,
    pub guest_prop: Option<CompanionProp>,
}

impl PropsMeshBuffer3d {
    /// Pre-allocate scratch capacity so per-frame 3D desk & prop updates perform zero heap allocations.
    pub fn with_capacity() -> Self {
        Self {
            vertices: Vec::with_capacity(4_200 * PROP_VERTEX_FLOATS),
            indices: Vec::with_capacity(14_000),
            ..Self::default()
        }
    }

    #[inline]
    pub fn clear(&mut self) {
        self.vertices.clear();
        self.indices.clear();
        self.opaque_range = MeshRange::default();
        self.alpha_range = MeshRange::default();
        self.has_keyboard = false;
        self.has_pointer = false;
        self.guest_prop = None;
    }

    #[inline]
    pub fn vertex_count(&self) -> usize {
        self.vertices.len() / PROP_VERTEX_FLOATS
    }
}

/// Column-major 4x4 model matrix of the tilted 3D 65% mechanical keyboard `boardGroup`.
#[inline]
pub fn board_model_matrix_3d(board_center_x: f32) -> [f32; 16] {
    mat4_trs_yxz(
        [board_center_x, KEYBOARD_BASE_Y, KEYBOARD_CENTER_Z],
        KEYBOARD_TILT_PITCH,
        KEYBOARD_TILT_YAW,
        0.0,
        [1.0, 1.0, 1.0],
    )
}

/// Back-aligned Z center of the Magic Trackpad so its cat-near (`-Z`) edge aligns toward the cat
/// with the 65% keyboard's cat-near bezel.
#[inline]
pub fn trackpad_center_z_3d() -> f32 {
    KEYBOARD_CENTER_Z + (TRACKPAD_DEPTH_3D - CHASSIS_DEPTH_3D) * 0.5 + 0.035
}

/// Column-major 4x4 model matrix of the viewer-left Magic Trackpad frame.
#[inline]
pub fn trackpad_model_matrix_3d() -> [f32; 16] {
    mat4_trs_yxz(
        [POINTER_HOME_X, POINTER_BASE_Y, trackpad_center_z_3d()],
        POINTER_TILT_PITCH,
        POINTER_TILT_YAW,
        0.0,
        [1.0, 1.0, 1.0],
    )
}

/// Column-major 4x4 model matrix of the viewer-left wireless mouse mat frame.
#[inline]
pub fn mouse_mat_model_matrix_3d() -> [f32; 16] {
    mat4_trs_yxz(
        [POINTER_HOME_X, POINTER_BASE_Y, MOUSE_MAT_CENTER_Z],
        POINTER_TILT_PITCH,
        POINTER_TILT_YAW,
        0.0,
        [1.0, 1.0, 1.0],
    )
}

/// Resolve the exact 3D world-space strike target on top of keycap `spec` on a keyboard centered at `board_center_x`.
///
/// - In [`KeyboardOrientation::Cat`] (default): Spacebar (`row 4`) sits at `screen_row = 0` closest
///   to the cat's paws, Esc (`row 0`) sits at `screen_row = 4` closest to the viewer, and columns mirror.
/// - When `for_tail && spec.id == "space"`, targets the viewer-right end of the Spacebar closest to
///   the cat's right hip for a natural swan-neck 3rd-hand tail tap.
pub fn keycap_world_target_3d_at(
    board_center_x: f32,
    spec: &Key65Spec,
    orientation: KeyboardOrientation,
    for_tail: bool,
) -> [f32; 3] {
    let (su_start, uw, srow) = screen_oriented_key_bounds(spec, orientation);
    let u_target = if for_tail && spec.id == "space" {
        su_start + uw * 0.76
    } else {
        su_start + uw * 0.5
    };
    let r_center = (srow as f32) + 0.5;
    let local_x = (u_target - KEY_GRID_65_UNITS * 0.5) * KEY_UNIT_3D;
    let local_z = (r_center - (KEY_GRID_65_ROWS as f32) * 0.5) * KEY_UNIT_3D;
    let local_y = KEYCAP_BASE_Y_3D + KEYCAP_HEIGHT_3D;
    mat4_transform_point3(
        board_model_matrix_3d(board_center_x),
        [local_x, local_y, local_z],
    )
}

/// Resolve the exact 3D world-space strike target on top of keycap `spec` on the host pet's 65% keyboard.
#[inline]
pub fn keycap_world_target_3d(
    spec: &Key65Spec,
    orientation: KeyboardOrientation,
    for_tail: bool,
) -> [f32; 3] {
    keycap_world_target_3d_at(MAIN_KEYBOARD_CENTER_X, spec, orientation, for_tail)
}

/// Map normalized screen-oriented keyboard `(u, v)` coordinates (`[0, 1] x [0, 1]`) onto the exact
/// tilted 3D `boardGroup` keycap top plane at `board_center_x`.
#[inline]
pub fn keyboard_uv_world_target_3d_at(board_center_x: f32, u: f32, v: f32) -> [f32; 3] {
    let uc = u.clamp(0.0, 1.0);
    let vc = v.clamp(0.0, 1.0);
    let local_x = (uc - 0.5) * (KEY_GRID_65_UNITS * KEY_UNIT_3D);
    let local_z = (vc - 0.5) * ((KEY_GRID_65_ROWS as f32) * KEY_UNIT_3D);
    let local_y = KEYCAP_BASE_Y_3D + KEYCAP_HEIGHT_3D;
    mat4_transform_point3(
        board_model_matrix_3d(board_center_x),
        [local_x, local_y, local_z],
    )
}

/// Map normalized screen-oriented keyboard `(u, v)` coordinates onto the host pet's 3D keyboard top plane.
#[inline]
pub fn keyboard_uv_world_target_3d(u: f32, v: f32) -> [f32; 3] {
    keyboard_uv_world_target_3d_at(MAIN_KEYBOARD_CENTER_X, u, v)
}

#[inline]
fn oriented_pointer_uv(orientation: KeyboardOrientation, cursor_pos: [f32; 2]) -> (f32, f32) {
    let raw_u = if cursor_pos[0].is_finite() {
        cursor_pos[0].clamp(0.0, 1.0)
    } else {
        0.5
    };
    let raw_v = if cursor_pos[1].is_finite() {
        cursor_pos[1].clamp(0.0, 1.0)
    } else {
        0.5
    };
    match orientation {
        KeyboardOrientation::Cat => (1.0 - raw_u, 1.0 - raw_v),
        KeyboardOrientation::Viewer => (raw_u, raw_v),
    }
}

#[inline]
fn trackpad_wedge_top_y_at_z(local_z: f32, orientation: KeyboardOrientation) -> f32 {
    let t_z = ((local_z / TRACKPAD_DEPTH_3D) + 0.5).clamp(0.0, 1.0);
    match orientation {
        // Facing the cat (-Z): low slim wrist edge near cat (-Z), elevated rail toward viewer (+Z)
        KeyboardOrientation::Cat => lerp(TRACKPAD_LOW_H_3D, TRACKPAD_HIGH_H_3D, t_z),
        // Facing the viewer (+Z): elevated rail away from viewer (-Z), low slim wrist edge near viewer (+Z)
        KeyboardOrientation::Viewer => lerp(TRACKPAD_HIGH_H_3D, TRACKPAD_LOW_H_3D, t_z),
    }
}

/// Evaluate complete 3D layout & orientation metadata for the viewer-left Magic Trackpad or wireless mouse.
pub fn evaluate_pointer_layout_3d(
    trackpad_enabled: bool,
    orientation: KeyboardOrientation,
    cursor_pos: [f32; 2],
    click_press: f32,
) -> PointerLayout3d {
    let press = click_press.clamp(0.0, 1.2);
    let (u, v) = oriented_pointer_uv(orientation, cursor_pos);

    if trackpad_enabled {
        let pad_mat = trackpad_model_matrix_3d();
        let touch_x = (u - 0.5) * (TRACKPAD_WIDTH_3D * TRACKPAD_USABLE_RATIO);
        let touch_z = (v - 0.5) * (TRACKPAD_DEPTH_3D * TRACKPAD_USABLE_RATIO);
        let depression = press * 0.010;
        let glass_top_y =
            trackpad_wedge_top_y_at_z(touch_z, orientation) + TRACKPAD_GLASS_H_3D - depression;
        let world_target = mat4_transform_point3(pad_mat, [touch_x, glass_top_y + 0.004, touch_z]);
        let shell_center_world = mat4_transform_point3(
            pad_mat,
            [
                0.0,
                0.5 * (TRACKPAD_LOW_H_3D + TRACKPAD_HIGH_H_3D) - depression,
                0.0,
            ],
        );
        let (cat_h, viewer_h) = match orientation {
            KeyboardOrientation::Cat => (TRACKPAD_LOW_H_3D, TRACKPAD_HIGH_H_3D),
            KeyboardOrientation::Viewer => (TRACKPAD_HIGH_H_3D, TRACKPAD_LOW_H_3D),
        };
        PointerLayout3d {
            trackpad_enabled: true,
            orientation,
            world_target,
            shell_center_world,
            wedge_cat_edge_height: cat_h,
            wedge_viewer_edge_height: viewer_h,
            mouse_buttons_dir_z: 0.0,
            click_depression: depression,
        }
    } else {
        let mat_model = mouse_mat_model_matrix_3d();
        let travel_x = (u - 0.5) * 0.24;
        let travel_z = (v - 0.5) * 0.18;
        let buttons_dir_z = match orientation {
            // Palm heel toward cat (-Z), L/R buttons & scroll wheel toward viewer (+Z)
            KeyboardOrientation::Cat => 1.0,
            // Palm heel toward viewer (+Z), L/R buttons & scroll wheel away from viewer (-Z)
            KeyboardOrientation::Viewer => -1.0,
        };
        let depression = press * 0.016;
        let shell_center_world =
            mat4_transform_point3(mat_model, [travel_x, 0.012 - depression * 0.5, travel_z]);
        let paw_local = [
            travel_x,
            0.096 - depression,
            travel_z + buttons_dir_z * 0.028,
        ];
        let world_target = mat4_transform_point3(mat_model, paw_local);
        PointerLayout3d {
            trackpad_enabled: false,
            orientation,
            world_target,
            shell_center_world,
            wedge_cat_edge_height: 0.0,
            wedge_viewer_edge_height: 0.0,
            mouse_buttons_dir_z: buttons_dir_z,
            click_depression: depression,
        }
    }
}

/// Resolve the exact 3D world-space paw landing target on the Magic Trackpad or wireless mouse.
#[inline]
pub fn pointer_world_target_3d(
    trackpad_enabled: bool,
    orientation: KeyboardOrientation,
    cursor_pos: [f32; 2],
) -> [f32; 3] {
    evaluate_pointer_layout_3d(trackpad_enabled, orientation, cursor_pos, 0.0).world_target
}

/// Resolve natural 3D forepaw world targets `(left_world, right_world, blend_reach)` for a visiting
/// friend's cat across all 6 [`CompanionProp`]s (including rhythmic home-row typing taps on
/// `CompanionProp::Keyboard` when `Guest Typing Feedback` is active).
pub fn guest_prop_paw_targets_3d(
    guest: &GuestPetState,
    orientation: KeyboardOrientation,
) -> Option<([f32; 3], [f32; 3], f32)> {
    let cx = GUEST_CAT_WORLD_X;
    match guest.prop {
        CompanionProp::Pure => None,
        CompanionProp::Keyboard => {
            let badge_alpha = guest.typing_badge_alpha();
            if badge_alpha <= 0.005 {
                return None;
            }
            let reach = badge_alpha * badge_alpha * (3.0 - 2.0 * badge_alpha);
            // Pick viewer-left and viewer-right home-row keys in active orientation
            let (left_id, right_id) = match orientation {
                KeyboardOrientation::Cat => ("KeyJ", "KeyF"),
                KeyboardOrientation::Viewer => ("KeyF", "KeyJ"),
            };
            let mut l_pos = keycap_world_target_3d_at(
                GUEST_KEYBOARD_CENTER_X,
                resolve_65_key_spec(left_id),
                orientation,
                false,
            );
            let mut r_pos = keycap_world_target_3d_at(
                GUEST_KEYBOARD_CENTER_X,
                resolve_65_key_spec(right_id),
                orientation,
                false,
            );
            let wave = (guest.typing_badge_timer_secs * 18.0).sin();
            l_pos[1] += (-wave).max(0.0) * 0.11 - wave.max(0.0) * 0.022;
            r_pos[1] += wave.max(0.0) * 0.11 - (-wave).max(0.0) * 0.022;
            Some((l_pos, r_pos, reach))
        }
        CompanionProp::Book => Some(([cx - 0.27, 0.095, 0.79], [cx + 0.27, 0.095, 0.79], 0.78)),
        CompanionProp::Cafe => Some(([cx - 0.24, 0.110, 0.65], [cx + 0.16, 0.110, 0.70], 0.68)),
        CompanionProp::Cushion => Some(([cx - 0.23, 0.145, 0.58], [cx + 0.23, 0.145, 0.58], 0.55)),
        CompanionProp::Scratcher => {
            Some(([cx - 0.23, 0.125, 0.58], [cx + 0.23, 0.125, 0.58], 0.55))
        }
    }
}

fn keycap_theme_colors(accent: KeyAccent, white_keyboard: bool) -> ([f32; 3], [f32; 3], [f32; 3]) {
    match (accent, white_keyboard) {
        (KeyAccent::Orange, _) => (hex_rgb(0xF59B2E), hex_rgb(0xC97418), hex_rgb(0xFFFDF8)),
        (KeyAccent::Normal, true) => (hex_rgb(0xF8F7F2), hex_rgb(0xDAD7CD), hex_rgb(0x2B2E36)),
        (KeyAccent::Mod, true) => (hex_rgb(0xE5E3DA), hex_rgb(0xC4C0B4), hex_rgb(0x2B2E36)),
        (KeyAccent::Normal, false) => (hex_rgb(0x303644), hex_rgb(0x20242F), hex_rgb(0xE6ECF8)),
        (KeyAccent::Mod, false) => (hex_rgb(0x232834), hex_rgb(0x171A23), hex_rgb(0xBAC4D8)),
    }
}

fn resolve_keycap_activation_main(main: &MainPetScene, pose: &CatPose, spec_id: &str) -> f32 {
    let mut act = 0.0_f32;
    if main
        .pet
        .pressed_keys
        .iter()
        .any(|raw| resolve_65_key_spec(raw).id == spec_id)
    {
        act = 1.0;
    }
    if pose.left_paw_contact > PAW_KEY_CONTACT_THRESHOLD
        && main
            .pet
            .active_key_for_paw(PawSide::Left)
            .is_some_and(|k| resolve_65_key_spec(k).id == spec_id)
    {
        act = act.max(pose.left_paw_contact.clamp(0.0, 1.0));
    }
    if pose.right_paw_contact > PAW_KEY_CONTACT_THRESHOLD
        && main
            .pet
            .active_key_for_paw(PawSide::Right)
            .is_some_and(|k| resolve_65_key_spec(k).id == spec_id)
    {
        act = act.max(pose.right_paw_contact.clamp(0.0, 1.0));
    }
    if pose.tail_key_reach > PAW_KEY_CONTACT_THRESHOLD
        && main
            .pet
            .active_tail_key()
            .is_some_and(|k| resolve_65_key_spec(k).id == spec_id)
    {
        act = act.max(pose.tail_key_reach.clamp(0.0, 1.0));
    }
    act
}

fn resolve_keycap_activation_guest(
    guest: &GuestPetState,
    orientation: KeyboardOrientation,
    spec_id: &str,
) -> f32 {
    let badge_alpha = guest.typing_badge_alpha();
    if badge_alpha <= 0.005 {
        return 0.0;
    }
    let (left_id, right_id) = match orientation {
        KeyboardOrientation::Cat => ("j", "f"),
        KeyboardOrientation::Viewer => ("f", "j"),
    };
    let wave = (guest.typing_badge_timer_secs * 18.0).sin();
    if spec_id == left_id {
        ((0.40 + 0.60 * wave.max(0.0)) * badge_alpha).clamp(0.0, 1.0)
    } else if spec_id == right_id {
        ((0.40 + 0.60 * (-wave).max(0.0)) * badge_alpha).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Evaluate all 66 keycaps of the 3D 65% mechanical keyboard for headless layout/orientation/glow inspection.
pub fn evaluate_keyboard_65_layout_3d(
    board_center_x: f32,
    orientation: KeyboardOrientation,
    white_keyboard: bool,
    mut activation_for_key: impl FnMut(&str) -> f32,
) -> Vec<KeycapLayoutEntry3d> {
    let board_mat = board_model_matrix_3d(board_center_x);
    let legend_rotated_180 = orientation == KeyboardOrientation::Cat;
    let rot_sign = if legend_rotated_180 { -1.0 } else { 1.0 };
    let warm_glow_rgb = hex_rgb(0xFFD15C);

    let mut out = Vec::with_capacity(KEYBOARD_KEYS_65.len());
    for spec in KEYBOARD_KEYS_65 {
        let (su_start, uw, srow) = screen_oriented_key_bounds(spec, orientation);
        let su_center = su_start + uw * 0.5;
        let r_center = (srow as f32) + 0.5;
        let lx = (su_center - KEY_GRID_65_UNITS * 0.5) * KEY_UNIT_3D;
        let lz = (r_center - (KEY_GRID_65_ROWS as f32) * 0.5) * KEY_UNIT_3D;

        let act = activation_for_key(spec.id).clamp(0.0, 1.0);
        let press_depth = KEYCAP_PRESS_DEPTH_3D * act;
        let glow = act * 0.92;
        let (base_top, _, _) = keycap_theme_colors(spec.accent, white_keyboard);
        let top_rgb = lerp3(base_top, warm_glow_rgb, act * 0.72);

        let top_y = KEYCAP_BASE_Y_3D + KEYCAP_HEIGHT_3D - press_depth;
        let world_top_center = mat4_transform_point3(board_mat, [lx, top_y, lz]);

        let first_legend_stroke_local = first_keycap_legend_stroke(spec.label, uw).map(|(a, b)| {
            (
                [a[0] * rot_sign, a[1] * rot_sign],
                [b[0] * rot_sign, b[1] * rot_sign],
            )
        });

        out.push(KeycapLayoutEntry3d {
            id: spec.id,
            label: spec.label,
            accent: spec.accent,
            screen_row: srow,
            screen_u_center: su_center,
            local_center: [lx, KEYCAP_BASE_Y_3D - press_depth, lz],
            world_top_center,
            press_depth,
            glow,
            top_rgb,
            legend_rotated_180,
            first_legend_stroke_local,
        });
    }
    out
}

/// Build the complete per-frame batched 3D props buffer (`opaque_range` + translucent `alpha_range`)
/// for either `RenderScene::Main` or `RenderScene::Guest`.
pub fn build_scene_props_mesh_3d(scene: &RenderScene, out: &mut PropsMeshBuffer3d) {
    out.clear();
    let mut alpha_verts: Vec<f32> = Vec::with_capacity(240 * PROP_VERTEX_FLOATS);
    let mut alpha_indices: Vec<u16> = Vec::with_capacity(720);

    match scene {
        RenderScene::Main(main) => {
            let pose = main.pet.pose();
            let scruff = pose.scruff_amount.clamp(0.0, 1.0);
            let ground_fade = (1.0 - scruff * 0.65).clamp(0.0, 1.0);

            if main.desk_peripherals_hidden {
                out.has_keyboard = false;
                out.has_pointer = false;
                if ground_fade > 0.02 {
                    append_soft_shadow_disc(
                        &mut alpha_verts,
                        &mut alpha_indices,
                        [MAIN_CAT_WORLD_X + pose.spine_lean * 0.075, 0.002, 0.04],
                        [0.56, 0.30],
                        0.0,
                        0.22 * ground_fade,
                    );
                }
            } else {
                out.has_keyboard = true;
                out.has_pointer = true;

                let s_opaque = begin_prop_range(&out.vertices, &out.indices);
                append_keyboard_65_3d(
                    &mut out.vertices,
                    &mut out.indices,
                    MAIN_KEYBOARD_CENTER_X,
                    main.keyboard_orientation,
                    main.white_keyboard,
                    |id| resolve_keycap_activation_main(main, &pose, id),
                );

                let click_press = pose.mouse_click_impulse
                    + if main.pet.rig.is_mouse_button_held() {
                        0.45
                    } else {
                        0.0
                    };
                let accent_rgb = rgba_to_rgb_f32(main.pet.palette().collar_accent);

                if main.trackpad_enabled {
                    append_magic_trackpad_3d(
                        &mut out.vertices,
                        &mut out.indices,
                        &mut alpha_verts,
                        &mut alpha_indices,
                        main.keyboard_orientation,
                        main.white_keyboard,
                        main.pet.cursor_position,
                        click_press,
                        accent_rgb,
                    );
                } else {
                    append_wireless_mouse_3d(
                        &mut out.vertices,
                        &mut out.indices,
                        main.keyboard_orientation,
                        main.white_keyboard,
                        main.pet.cursor_position,
                        click_press,
                        accent_rgb,
                    );
                }
                out.opaque_range = end_prop_range(s_opaque, &out.vertices, &out.indices);

                if ground_fade > 0.02 {
                    // Cat + keyboard + pointer soft grounding contact shadows
                    append_soft_shadow_disc(
                        &mut alpha_verts,
                        &mut alpha_indices,
                        [MAIN_CAT_WORLD_X + pose.spine_lean * 0.075, 0.002, 0.14],
                        [0.72, 0.42],
                        0.0,
                        0.26 * ground_fade,
                    );
                    append_soft_shadow_disc(
                        &mut alpha_verts,
                        &mut alpha_indices,
                        [MAIN_KEYBOARD_CENTER_X, 0.002, KEYBOARD_CENTER_Z + 0.02],
                        [CHASSIS_WIDTH_3D * 0.56, CHASSIS_DEPTH_3D * 0.62],
                        KEYBOARD_TILT_YAW,
                        0.32 * ground_fade,
                    );
                    let ptr_z = if main.trackpad_enabled {
                        trackpad_center_z_3d()
                    } else {
                        MOUSE_MAT_CENTER_Z
                    };
                    append_soft_shadow_disc(
                        &mut alpha_verts,
                        &mut alpha_indices,
                        [POINTER_HOME_X, 0.002, ptr_z + 0.02],
                        [0.34, 0.27],
                        POINTER_TILT_YAW,
                        0.26 * ground_fade,
                    );
                }
            }
        }
        RenderScene::Guest(guest_scene) => {
            build_guest_prop_mesh_3d(
                guest_scene,
                &mut out.vertices,
                &mut out.indices,
                &mut alpha_verts,
                &mut alpha_indices,
            );
            out.guest_prop = Some(guest_scene.guest.prop);
            out.has_keyboard = guest_scene.guest.prop == CompanionProp::Keyboard;
            out.has_pointer = false;
            if !out.indices.is_empty() {
                out.opaque_range = MeshRange {
                    first_index: 0,
                    index_count: out.indices.len() as i32,
                    first_vertex: 0,
                    vertex_count: out.vertices.len() / PROP_VERTEX_FLOATS,
                };
            }
        }
    }

    // Splice translucent `alpha_verts` / `alpha_indices` after opaque range for single-VBO rendering
    if !alpha_indices.is_empty() {
        let s_alpha = begin_prop_range(&out.vertices, &out.indices);
        let base_v = (out.vertices.len() / PROP_VERTEX_FLOATS) as u16;
        out.vertices.extend_from_slice(&alpha_verts);
        for idx in alpha_indices {
            out.indices.push(base_v + idx);
        }
        out.alpha_range = end_prop_range(s_alpha, &out.vertices, &out.indices);
    }
}

fn build_guest_prop_mesh_3d(
    guest_scene: &GuestPetScene,
    opaque_verts: &mut Vec<f32>,
    opaque_indices: &mut Vec<u16>,
    alpha_verts: &mut Vec<f32>,
    alpha_indices: &mut Vec<u16>,
) {
    let guest = &guest_scene.guest;
    let pose = guest.pose();
    let scruff = pose.scruff_amount.clamp(0.0, 1.0);
    let ground_fade = (1.0 - scruff * 0.65).clamp(0.0, 1.0);

    match guest.prop {
        CompanionProp::Pure => {
            if ground_fade > 0.02 {
                append_soft_shadow_disc(
                    alpha_verts,
                    alpha_indices,
                    [GUEST_CAT_WORLD_X, 0.002, 0.04],
                    [0.55, 0.29],
                    0.0,
                    0.20 * ground_fade,
                );
            }
        }
        CompanionProp::Cushion => {
            let accent = rgba_to_rgb_f32(guest.palette().collar_accent);
            append_guest_cushion_3d(opaque_verts, opaque_indices, accent);
            if ground_fade > 0.02 {
                append_soft_shadow_disc(
                    alpha_verts,
                    alpha_indices,
                    [GUEST_CAT_WORLD_X, 0.001, 0.22],
                    [0.92, 0.68],
                    0.0,
                    0.30 * ground_fade,
                );
            }
        }
        CompanionProp::Keyboard => {
            append_keyboard_65_3d(
                opaque_verts,
                opaque_indices,
                GUEST_KEYBOARD_CENTER_X,
                guest_scene.keyboard_orientation,
                guest_scene.white_keyboard,
                |id| resolve_keycap_activation_guest(guest, guest_scene.keyboard_orientation, id),
            );
            if ground_fade > 0.02 {
                append_soft_shadow_disc(
                    alpha_verts,
                    alpha_indices,
                    [GUEST_CAT_WORLD_X, 0.002, 0.14],
                    [0.70, 0.40],
                    0.0,
                    0.25 * ground_fade,
                );
                append_soft_shadow_disc(
                    alpha_verts,
                    alpha_indices,
                    [GUEST_KEYBOARD_CENTER_X, 0.002, KEYBOARD_CENTER_Z + 0.02],
                    [CHASSIS_WIDTH_3D * 0.56, CHASSIS_DEPTH_3D * 0.62],
                    KEYBOARD_TILT_YAW,
                    0.32 * ground_fade,
                );
            }
        }
        CompanionProp::Book => {
            append_guest_book_3d(opaque_verts, opaque_indices);
            if ground_fade > 0.02 {
                append_soft_shadow_disc(
                    alpha_verts,
                    alpha_indices,
                    [GUEST_CAT_WORLD_X, 0.002, 0.10],
                    [0.62, 0.34],
                    0.0,
                    0.22 * ground_fade,
                );
                append_soft_shadow_disc(
                    alpha_verts,
                    alpha_indices,
                    [GUEST_CAT_WORLD_X, 0.001, 0.96],
                    [0.68, 0.34],
                    0.0,
                    0.28 * ground_fade,
                );
            }
        }
        CompanionProp::Cafe => {
            let phase = guest.tail_sway_phase * TAU + pose.elapsed_secs * 1.4;
            append_guest_cafe_3d(
                opaque_verts,
                opaque_indices,
                alpha_verts,
                alpha_indices,
                phase,
            );
            if ground_fade > 0.02 {
                append_soft_shadow_disc(
                    alpha_verts,
                    alpha_indices,
                    [GUEST_CAT_WORLD_X, 0.002, 0.08],
                    [0.60, 0.33],
                    0.0,
                    0.22 * ground_fade,
                );
                append_soft_shadow_disc(
                    alpha_verts,
                    alpha_indices,
                    [GUEST_CAT_WORLD_X + 0.40, 0.001, 0.86],
                    [0.24, 0.20],
                    0.0,
                    0.28 * ground_fade,
                );
            }
        }
        CompanionProp::Scratcher => {
            append_guest_scratcher_3d(opaque_verts, opaque_indices);
            if ground_fade > 0.02 {
                append_soft_shadow_disc(
                    alpha_verts,
                    alpha_indices,
                    [GUEST_CAT_WORLD_X, 0.001, 0.24],
                    [0.92, 0.60],
                    0.0,
                    0.30 * ground_fade,
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Low-level vertex emitters & transformed geometric primitives
// ---------------------------------------------------------------------------

#[inline]
fn begin_prop_range(vertices: &[f32], indices: &[u16]) -> (usize, i32) {
    (vertices.len() / PROP_VERTEX_FLOATS, indices.len() as i32)
}

#[inline]
fn end_prop_range(start: (usize, i32), vertices: &[f32], indices: &[u16]) -> MeshRange {
    let v_now = vertices.len() / PROP_VERTEX_FLOATS;
    let i_now = indices.len() as i32;
    MeshRange {
        first_index: start.1,
        index_count: i_now - start.1,
        first_vertex: start.0,
        vertex_count: v_now - start.0,
    }
}

#[inline]
fn push_prop_vertex(
    vertices: &mut Vec<f32>,
    pos: [f32; 3],
    normal: [f32; 3],
    color_rgba: [f32; 4],
    spec: f32,
    glow: f32,
) -> u16 {
    let idx = (vertices.len() / PROP_VERTEX_FLOATS) as u16;
    let n = normalize3(normal);
    vertices.extend_from_slice(&[
        pos[0],
        pos[1],
        pos[2],
        n[0],
        n[1],
        n[2],
        color_rgba[0].clamp(0.0, 1.0),
        color_rgba[1].clamp(0.0, 1.0),
        color_rgba[2].clamp(0.0, 1.0),
        color_rgba[3].clamp(0.0, 1.0),
        spec,
        glow,
    ]);
    idx
}

type BoxFaceQuad = ([f32; 3], [[f32; 3]; 4], [f32; 3]);
type WedgeFaceQuad = ([f32; 3], [[f32; 3]; 4], [f32; 3], f32);

#[inline]
#[allow(clippy::too_many_arguments)]
fn push_transformed_vertex(
    vertices: &mut Vec<f32>,
    model: [f32; 16],
    nrm_mat: [f32; 9],
    local_pos: [f32; 3],
    local_nrm: [f32; 3],
    rgb: [f32; 3],
    spec: f32,
    glow: f32,
) -> u16 {
    let wp = mat4_transform_point3(model, local_pos);
    let wn = normalize3(mat3_mul_vec3(nrm_mat, local_nrm));
    push_prop_vertex(vertices, wp, wn, [rgb[0], rgb[1], rgb[2], 1.0], spec, glow)
}

#[allow(clippy::too_many_arguments)]
fn append_transformed_box(
    vertices: &mut Vec<f32>,
    indices: &mut Vec<u16>,
    model: [f32; 16],
    nrm_mat: [f32; 9],
    center: [f32; 3],
    half: [f32; 3],
    top_rgb: [f32; 3],
    side_rgb: [f32; 3],
    spec: f32,
    glow: f32,
) {
    let faces: [BoxFaceQuad; 6] = [
        (
            [0.0, 1.0, 0.0],
            [
                [-1.0, 1.0, -1.0],
                [-1.0, 1.0, 1.0],
                [1.0, 1.0, 1.0],
                [1.0, 1.0, -1.0],
            ],
            top_rgb,
        ),
        (
            [0.0, -1.0, 0.0],
            [
                [-1.0, -1.0, -1.0],
                [1.0, -1.0, -1.0],
                [1.0, -1.0, 1.0],
                [-1.0, -1.0, 1.0],
            ],
            side_rgb,
        ),
        (
            [0.0, 0.0, 1.0],
            [
                [-1.0, -1.0, 1.0],
                [1.0, -1.0, 1.0],
                [1.0, 1.0, 1.0],
                [-1.0, 1.0, 1.0],
            ],
            side_rgb,
        ),
        (
            [0.0, 0.0, -1.0],
            [
                [1.0, -1.0, -1.0],
                [-1.0, -1.0, -1.0],
                [-1.0, 1.0, -1.0],
                [1.0, 1.0, -1.0],
            ],
            side_rgb,
        ),
        (
            [1.0, 0.0, 0.0],
            [
                [1.0, -1.0, 1.0],
                [1.0, -1.0, -1.0],
                [1.0, 1.0, -1.0],
                [1.0, 1.0, 1.0],
            ],
            side_rgb,
        ),
        (
            [-1.0, 0.0, 0.0],
            [
                [-1.0, -1.0, -1.0],
                [-1.0, -1.0, 1.0],
                [-1.0, 1.0, 1.0],
                [-1.0, 1.0, -1.0],
            ],
            side_rgb,
        ),
    ];

    for (normal, quad, col) in faces {
        let base = (vertices.len() / PROP_VERTEX_FLOATS) as u16;
        for corner in quad {
            let p = [
                center[0] + corner[0] * half[0],
                center[1] + corner[1] * half[1],
                center[2] + corner[2] * half[2],
            ];
            push_transformed_vertex(vertices, model, nrm_mat, p, normal, col, spec, glow);
        }
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
}

/// Append a rounded-corner extruded 3D slab (`y in [y0, y0 + height]`) transformed by `model`.
#[allow(clippy::too_many_arguments)]
fn append_rounded_slab(
    vertices: &mut Vec<f32>,
    indices: &mut Vec<u16>,
    model: [f32; 16],
    nrm_mat: [f32; 9],
    width: f32,
    depth: f32,
    y0: f32,
    height: f32,
    corner_r: f32,
    top_rgb: [f32; 3],
    side_rgb: [f32; 3],
    spec: f32,
) {
    let hw = width * 0.5;
    let hd = depth * 0.5;
    let r = corner_r.clamp(0.002, hw.min(hd) * 0.9);
    let corner_segs = 3_usize;
    let mut ring: Vec<([f32; 2], [f32; 2])> = Vec::with_capacity((corner_segs + 1) * 4);

    let centers = [
        ([hw - r, hd - r], 0.0_f32),
        ([-hw + r, hd - r], PI * 0.5),
        ([-hw + r, -hd + r], PI),
        ([hw - r, -hd + r], PI * 1.5),
    ];
    for (c, start_ang) in centers {
        for step in 0..=corner_segs {
            let ang = start_ang + (step as f32 / corner_segs as f32) * (PI * 0.5);
            let (sa, ca) = ang.sin_cos();
            ring.push(([c[0] + ca * r, c[1] + sa * r], [ca, sa]));
        }
    }

    let n = ring.len();
    let y1 = y0 + height;

    // Top cap fan
    let top_center = push_transformed_vertex(
        vertices,
        model,
        nrm_mat,
        [0.0, y1, 0.0],
        [0.0, 1.0, 0.0],
        top_rgb,
        spec,
        0.0,
    );
    let top_ring_base = (vertices.len() / PROP_VERTEX_FLOATS) as u16;
    for &(pt, _) in &ring {
        push_transformed_vertex(
            vertices,
            model,
            nrm_mat,
            [pt[0], y1, pt[1]],
            [0.0, 1.0, 0.0],
            top_rgb,
            spec,
            0.0,
        );
    }
    for i in 0..n {
        let next = (i + 1) % n;
        indices.extend_from_slice(&[
            top_center,
            top_ring_base + next as u16,
            top_ring_base + i as u16,
        ]);
    }

    // Perimeter side wall
    let wall_base = (vertices.len() / PROP_VERTEX_FLOATS) as u16;
    for &(pt, n2) in &ring {
        let side_n = [n2[0], 0.0, n2[1]];
        push_transformed_vertex(
            vertices,
            model,
            nrm_mat,
            [pt[0], y1, pt[1]],
            side_n,
            side_rgb,
            spec,
            0.0,
        );
        push_transformed_vertex(
            vertices,
            model,
            nrm_mat,
            [pt[0], y0, pt[1]],
            side_n,
            side_rgb,
            spec * 0.6,
            0.0,
        );
    }
    for i in 0..n {
        let next = (i + 1) % n;
        let t0 = wall_base + (i as u16) * 2;
        let b0 = t0 + 1;
        let t1 = wall_base + (next as u16) * 2;
        let b1 = t1 + 1;
        indices.extend_from_slice(&[t0, t1, b0, t1, b1, b0]);
    }
}

/// Append a 4-sided beveled PBT keycap frustum (`base_w x base_d` tapering to `top_w x top_d` over `height`).
#[allow(clippy::too_many_arguments)]
fn append_beveled_keycap_frustum(
    vertices: &mut Vec<f32>,
    indices: &mut Vec<u16>,
    model: [f32; 16],
    nrm_mat: [f32; 9],
    cx: f32,
    y0: f32,
    cz: f32,
    base_hw: f32,
    base_hd: f32,
    top_hw: f32,
    top_hd: f32,
    height: f32,
    top_rgb: [f32; 3],
    side_rgb: [f32; 3],
    spec: f32,
    glow: f32,
) {
    let y1 = y0 + height;

    // Top face (+Y)
    let top_base = (vertices.len() / PROP_VERTEX_FLOATS) as u16;
    for (sx, sz) in [(-1.0, -1.0), (-1.0, 1.0), (1.0, 1.0), (1.0, -1.0)] {
        push_transformed_vertex(
            vertices,
            model,
            nrm_mat,
            [cx + sx * top_hw, y1, cz + sz * top_hd],
            [0.0, 1.0, 0.0],
            top_rgb,
            spec,
            glow,
        );
    }
    indices.extend_from_slice(&[
        top_base,
        top_base + 1,
        top_base + 2,
        top_base,
        top_base + 2,
        top_base + 3,
    ]);

    // 4 sloped side walls with exact frustum slope normals
    let dx = (base_hw - top_hw).max(0.0);
    let dz = (base_hd - top_hd).max(0.0);
    let nx_slope = normalize3([height, dx, 0.0]);
    let nz_slope = normalize3([0.0, dz, height]);

    let walls: [([f32; 3], [[f32; 3]; 4]); 4] = [
        // Front (+Z)
        (
            [0.0, nz_slope[1], nz_slope[2]],
            [
                [cx - base_hw, y0, cz + base_hd],
                [cx + base_hw, y0, cz + base_hd],
                [cx + top_hw, y1, cz + top_hd],
                [cx - top_hw, y1, cz + top_hd],
            ],
        ),
        // Back (-Z)
        (
            [0.0, nz_slope[1], -nz_slope[2]],
            [
                [cx + base_hw, y0, cz - base_hd],
                [cx - base_hw, y0, cz - base_hd],
                [cx - top_hw, y1, cz - top_hd],
                [cx + top_hw, y1, cz - top_hd],
            ],
        ),
        // Right (+X)
        (
            [nx_slope[0], nx_slope[1], 0.0],
            [
                [cx + base_hw, y0, cz + base_hd],
                [cx + base_hw, y0, cz - base_hd],
                [cx + top_hw, y1, cz - top_hd],
                [cx + top_hw, y1, cz + top_hd],
            ],
        ),
        // Left (-X)
        (
            [-nx_slope[0], nx_slope[1], 0.0],
            [
                [cx - base_hw, y0, cz - base_hd],
                [cx - base_hw, y0, cz + base_hd],
                [cx - top_hw, y1, cz + top_hd],
                [cx - top_hw, y1, cz - top_hd],
            ],
        ),
    ];

    for (nrm, quad) in walls {
        let base = (vertices.len() / PROP_VERTEX_FLOATS) as u16;
        for p in quad {
            push_transformed_vertex(
                vertices,
                model,
                nrm_mat,
                p,
                nrm,
                side_rgb,
                spec * 0.75,
                glow * 0.8,
            );
        }
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
}

/// Append a crisp 2D stroke quad on the horizontal `y` plane (`normal = +Y`) transformed by `model`.
#[allow(clippy::too_many_arguments)]
fn append_flat_stroke_quad(
    vertices: &mut Vec<f32>,
    indices: &mut Vec<u16>,
    model: [f32; 16],
    nrm_mat: [f32; 9],
    y: f32,
    a: [f32; 2],
    b: [f32; 2],
    half_thickness: f32,
    rgb: [f32; 3],
    glow: f32,
) {
    let vx = b[0] - a[0];
    let vz = b[1] - a[1];
    let len = vx.hypot(vz);
    let (ux, uz) = if len > 1e-5 {
        (vx / len, vz / len)
    } else {
        (1.0, 0.0)
    };
    let px = -uz * half_thickness;
    let pz = ux * half_thickness;
    let ex = ux * (half_thickness * 0.45);
    let ez = uz * (half_thickness * 0.45);

    let corners = [
        [a[0] - ex - px, y, a[1] - ez - pz],
        [a[0] - ex + px, y, a[1] - ez + pz],
        [b[0] + ex + px, y, b[1] + ez + pz],
        [b[0] + ex - px, y, b[1] + ez - pz],
    ];
    let base = (vertices.len() / PROP_VERTEX_FLOATS) as u16;
    for c in corners {
        push_transformed_vertex(
            vertices,
            model,
            nrm_mat,
            c,
            [0.0, 1.0, 0.0],
            rgb,
            0.05,
            glow,
        );
    }
    indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}

/// Append a soft radial alpha-feathered contact shadow ellipse on `y` (`alpha` = `center_alpha -> 0.0`).
fn append_soft_shadow_disc(
    alpha_verts: &mut Vec<f32>,
    alpha_indices: &mut Vec<u16>,
    center: [f32; 3],
    radii_xz: [f32; 2],
    yaw: f32,
    center_alpha: f32,
) {
    let a = center_alpha.clamp(0.0, 0.75);
    if a <= 0.004 {
        return;
    }
    let shadow_rgb = [0.035, 0.045, 0.070];
    let segs = 20_u16;
    let (sy, cy) = yaw.sin_cos();
    let map_xz = |lx: f32, lz: f32| -> [f32; 3] {
        [
            center[0] + lx * cy + lz * sy,
            center[1],
            center[2] - lx * sy + lz * cy,
        ]
    };

    let c_idx = push_prop_vertex(
        alpha_verts,
        center,
        [0.0, 1.0, 0.0],
        [shadow_rgb[0], shadow_rgb[1], shadow_rgb[2], a],
        0.0,
        0.0,
    );
    let mid_base = (alpha_verts.len() / PROP_VERTEX_FLOATS) as u16;
    for i in 0..=segs {
        let ang = (f32::from(i) / f32::from(segs)) * TAU;
        let (sa, ca) = ang.sin_cos();
        let p = map_xz(ca * radii_xz[0] * 0.58, sa * radii_xz[1] * 0.58);
        push_prop_vertex(
            alpha_verts,
            p,
            [0.0, 1.0, 0.0],
            [shadow_rgb[0], shadow_rgb[1], shadow_rgb[2], a * 0.48],
            0.0,
            0.0,
        );
    }
    let outer_base = (alpha_verts.len() / PROP_VERTEX_FLOATS) as u16;
    for i in 0..=segs {
        let ang = (f32::from(i) / f32::from(segs)) * TAU;
        let (sa, ca) = ang.sin_cos();
        let p = map_xz(ca * radii_xz[0], sa * radii_xz[1]);
        push_prop_vertex(
            alpha_verts,
            p,
            [0.0, 1.0, 0.0],
            [shadow_rgb[0], shadow_rgb[1], shadow_rgb[2], 0.0],
            0.0,
            0.0,
        );
    }

    for i in 0..segs {
        alpha_indices.extend_from_slice(&[c_idx, mid_base + i + 1, mid_base + i]);
        let m0 = mid_base + i;
        let m1 = mid_base + i + 1;
        let o0 = outer_base + i;
        let o1 = outer_base + i + 1;
        alpha_indices.extend_from_slice(&[m0, m1, o0, m1, o1, o0]);
    }
}

// ---------------------------------------------------------------------------
// 1. Procedural 3D 65% Mechanical Keyboard + 180°-Orientable Vector Legends
// ---------------------------------------------------------------------------

type StrokeSeg2d = ([f32; 2], [f32; 2]);

fn glyph_strokes_2d(ch: char) -> &'static [StrokeSeg2d] {
    match ch.to_ascii_uppercase() {
        'A' => &[
            ([-0.75, 1.0], [0.0, -1.0]),
            ([0.0, -1.0], [0.75, 1.0]),
            ([-0.46, 0.32], [0.46, 0.32]),
        ],
        'B' => &[
            ([-0.65, -1.0], [-0.65, 1.0]),
            ([-0.65, -1.0], [0.45, -1.0]),
            ([0.45, -1.0], [0.65, -0.5]),
            ([0.65, -0.5], [0.45, 0.0]),
            ([-0.65, 0.0], [0.48, 0.0]),
            ([0.48, 0.0], [0.68, 0.5]),
            ([0.68, 0.5], [0.45, 1.0]),
            ([0.45, 1.0], [-0.65, 1.0]),
        ],
        'C' => &[
            ([0.65, -0.8], [0.1, -1.0]),
            ([0.1, -1.0], [-0.55, -0.7]),
            ([-0.55, -0.7], [-0.65, 0.0]),
            ([-0.65, 0.0], [-0.55, 0.7]),
            ([-0.55, 0.7], [0.1, 1.0]),
            ([0.1, 1.0], [0.65, 0.8]),
        ],
        'D' => &[
            ([-0.65, -1.0], [-0.65, 1.0]),
            ([-0.65, -1.0], [0.25, -1.0]),
            ([0.25, -1.0], [0.68, -0.45]),
            ([0.68, -0.45], [0.68, 0.45]),
            ([0.68, 0.45], [0.25, 1.0]),
            ([0.25, 1.0], [-0.65, 1.0]),
        ],
        'E' => &[
            ([0.65, -1.0], [-0.65, -1.0]),
            ([-0.65, -1.0], [-0.65, 1.0]),
            ([-0.65, 0.0], [0.45, 0.0]),
            ([-0.65, 1.0], [0.65, 1.0]),
        ],
        'F' => &[
            ([0.65, -1.0], [-0.65, -1.0]),
            ([-0.65, -1.0], [-0.65, 1.0]),
            ([-0.65, 0.0], [0.45, 0.0]),
        ],
        'G' => &[
            ([0.65, -0.8], [-0.2, -1.0]),
            ([-0.2, -1.0], [-0.65, -0.4]),
            ([-0.65, -0.4], [-0.65, 0.5]),
            ([-0.65, 0.5], [-0.15, 1.0]),
            ([-0.15, 1.0], [0.65, 0.85]),
            ([0.65, 0.85], [0.65, 0.1]),
            ([0.1, 0.1], [0.65, 0.1]),
        ],
        'H' => &[
            ([-0.65, -1.0], [-0.65, 1.0]),
            ([0.65, -1.0], [0.65, 1.0]),
            ([-0.65, 0.0], [0.65, 0.0]),
        ],
        'I' => &[
            ([-0.45, -1.0], [0.45, -1.0]),
            ([0.0, -1.0], [0.0, 1.0]),
            ([-0.45, 1.0], [0.45, 1.0]),
        ],
        'J' => &[
            ([0.45, -1.0], [0.45, 0.55]),
            ([0.45, 0.55], [0.05, 1.0]),
            ([0.05, 1.0], [-0.55, 0.65]),
        ],
        'K' => &[
            ([-0.65, -1.0], [-0.65, 1.0]),
            ([0.65, -1.0], [-0.55, 0.05]),
            ([-0.45, -0.05], [0.68, 1.0]),
        ],
        'L' => &[([-0.6, -1.0], [-0.6, 1.0]), ([-0.6, 1.0], [0.65, 1.0])],
        'M' => &[
            ([-0.78, 1.0], [-0.78, -1.0]),
            ([-0.78, -1.0], [0.0, 0.25]),
            ([0.0, 0.25], [0.78, -1.0]),
            ([0.78, -1.0], [0.78, 1.0]),
        ],
        'N' => &[
            ([-0.68, 1.0], [-0.68, -1.0]),
            ([-0.68, -1.0], [0.68, 1.0]),
            ([0.68, 1.0], [0.68, -1.0]),
        ],
        'O' | '0' => &[
            ([-0.55, -0.95], [0.55, -0.95]),
            ([0.55, -0.95], [0.68, 0.0]),
            ([0.68, 0.0], [0.55, 0.95]),
            ([0.55, 0.95], [-0.55, 0.95]),
            ([-0.55, 0.95], [-0.68, 0.0]),
            ([-0.68, 0.0], [-0.55, -0.95]),
        ],
        'P' => &[
            ([-0.65, -1.0], [-0.65, 1.0]),
            ([-0.65, -1.0], [0.48, -1.0]),
            ([0.48, -1.0], [0.68, -0.48]),
            ([0.68, -0.48], [0.48, 0.04]),
            ([0.48, 0.04], [-0.65, 0.04]),
        ],
        'Q' => &[
            ([-0.55, -0.95], [0.55, -0.95]),
            ([0.55, -0.95], [0.68, 0.85]),
            ([0.68, 0.85], [-0.55, 0.95]),
            ([-0.55, 0.95], [-0.68, -0.95]),
            ([0.15, 0.35], [0.78, 1.05]),
        ],
        'R' => &[
            ([-0.65, -1.0], [-0.65, 1.0]),
            ([-0.65, -1.0], [0.48, -1.0]),
            ([0.48, -1.0], [0.68, -0.48]),
            ([0.68, -0.48], [0.45, 0.02]),
            ([0.45, 0.02], [-0.65, 0.02]),
            ([0.05, 0.02], [0.68, 1.0]),
        ],
        'S' | '5' => &[
            ([0.62, -0.92], [-0.58, -0.92]),
            ([-0.58, -0.92], [-0.64, -0.04]),
            ([-0.64, -0.04], [0.58, 0.04]),
            ([0.58, 0.04], [0.64, 0.92]),
            ([0.64, 0.92], [-0.62, 0.92]),
        ],
        'T' => &[([-0.75, -1.0], [0.75, -1.0]), ([0.0, -1.0], [0.0, 1.0])],
        'U' => &[
            ([-0.65, -1.0], [-0.65, 0.65]),
            ([-0.65, 0.65], [0.0, 1.0]),
            ([0.0, 1.0], [0.65, 0.65]),
            ([0.65, 0.65], [0.65, -1.0]),
        ],
        'V' => &[([-0.72, -0.95], [0.0, 1.0]), ([0.0, 1.0], [0.72, -0.95])],
        'W' => &[
            ([-0.85, -1.0], [-0.42, 1.0]),
            ([-0.42, 1.0], [0.0, -0.25]),
            ([0.0, -0.25], [0.42, 1.0]),
            ([0.42, 1.0], [0.85, -1.0]),
        ],
        'X' => &[([-0.72, -1.0], [0.72, 1.0]), ([0.72, -1.0], [-0.72, 1.0])],
        'Y' => &[
            ([-0.72, -1.0], [0.0, 0.05]),
            ([0.72, -1.0], [0.0, 0.05]),
            ([0.0, 0.05], [0.0, 1.0]),
        ],
        'Z' | '2' => &[
            ([-0.68, -0.95], [0.68, -0.95]),
            ([0.68, -0.95], [-0.68, 0.95]),
            ([-0.68, 0.95], [0.68, 0.95]),
        ],
        '1' => &[([-0.35, -0.55], [0.1, -1.0]), ([0.1, -1.0], [0.1, 1.0])],
        '3' => &[
            ([-0.65, -0.95], [0.65, -0.95]),
            ([0.65, -0.95], [0.65, 0.95]),
            ([-0.3, 0.0], [0.65, 0.0]),
            ([-0.65, 0.95], [0.65, 0.95]),
        ],
        '4' => &[
            ([-0.65, -1.0], [-0.65, 0.15]),
            ([-0.65, 0.15], [0.7, 0.15]),
            ([0.38, -1.0], [0.38, 1.0]),
        ],
        '6' => &[
            ([0.6, -0.95], [-0.65, -0.95]),
            ([-0.65, -0.95], [-0.65, 0.95]),
            ([-0.65, 0.95], [0.65, 0.95]),
            ([0.65, 0.95], [0.65, 0.05]),
            ([0.65, 0.05], [-0.65, 0.05]),
        ],
        '7' => &[([-0.7, -0.95], [0.7, -0.95]), ([0.7, -0.95], [-0.18, 1.0])],
        '8' => &[
            ([-0.65, -0.95], [0.65, -0.95]),
            ([0.65, -0.95], [0.65, 0.95]),
            ([0.65, 0.95], [-0.65, 0.95]),
            ([-0.65, 0.95], [-0.65, -0.95]),
            ([-0.65, 0.0], [0.65, 0.0]),
        ],
        '9' => &[
            ([-0.65, -0.95], [0.65, -0.95]),
            ([0.65, -0.95], [0.65, 0.95]),
            ([0.65, 0.95], [-0.6, 0.95]),
            ([-0.65, -0.95], [-0.65, 0.0]),
            ([-0.65, 0.0], [0.65, 0.0]),
        ],
        '-' => &[([-0.6, 0.0], [0.6, 0.0])],
        '=' => &[([-0.6, -0.35], [0.6, -0.35]), ([-0.6, 0.35], [0.6, 0.35])],
        '[' => &[
            ([0.35, -0.95], [-0.35, -0.95]),
            ([-0.35, -0.95], [-0.35, 0.95]),
            ([-0.35, 0.95], [0.35, 0.95]),
        ],
        ']' => &[
            ([-0.35, -0.95], [0.35, -0.95]),
            ([0.35, -0.95], [0.35, 0.95]),
            ([0.35, 0.95], [-0.35, 0.95]),
        ],
        '\\' => &[([-0.55, -0.9], [0.55, 0.9])],
        '/' => &[([0.55, -0.9], [-0.55, 0.9])],
        ';' => &[([0.0, -0.45], [0.0, -0.2]), ([0.05, 0.35], [-0.2, 0.85])],
        '\'' => &[([0.0, -0.8], [0.0, -0.2])],
        ',' => &[([0.1, 0.45], [-0.2, 0.95])],
        '.' => &[([-0.12, 0.65], [0.12, 0.65])],
        '<' => &[([0.45, -0.65], [-0.45, 0.0]), ([-0.45, 0.0], [0.45, 0.65])],
        '>' => &[([-0.45, -0.65], [0.45, 0.0]), ([0.45, 0.0], [-0.45, 0.65])],
        '^' => &[([-0.65, 0.4], [0.0, -0.45]), ([0.0, -0.45], [0.65, 0.4])],
        _ => &[([-0.45, 0.0], [0.45, 0.0])],
    }
}

fn first_keycap_legend_stroke(label: &str, u_width: f32) -> Option<StrokeSeg2d> {
    if label.is_empty() {
        return None;
    }
    let is_lower_v = label == "v";
    let chars: Vec<char> = label.chars().collect();
    let count = chars.len();
    let top_half_w = ((u_width * KEY_UNIT_3D - 0.016).max(0.05)) * 0.40;
    let (glyph_sx, glyph_sz, pitch_x) = if count == 1 {
        let s = if is_lower_v { 0.014 } else { 0.018 };
        (s, s, 0.0)
    } else {
        let avail = (top_half_w * 1.55).min(0.085);
        let pitch = avail / (count as f32);
        (pitch * 0.36, 0.013, pitch)
    };
    let x_off = -(count.saturating_sub(1) as f32) * 0.5 * pitch_x;
    let segs = if is_lower_v {
        &[([-0.65, -0.4], [0.0, 0.45]), ([0.0, 0.45], [0.65, -0.4])][..]
    } else {
        glyph_strokes_2d(chars[0])
    };
    let &(a, b) = segs.first()?;
    Some((
        [x_off + a[0] * glyph_sx, a[1] * glyph_sz],
        [x_off + b[0] * glyph_sx, b[1] * glyph_sz],
    ))
}

#[allow(clippy::too_many_arguments)]
fn append_keycap_legend_3d(
    vertices: &mut Vec<f32>,
    indices: &mut Vec<u16>,
    model: [f32; 16],
    nrm_mat: [f32; 9],
    spec: &Key65Spec,
    cx: f32,
    top_y: f32,
    cz: f32,
    top_hw: f32,
    top_hd: f32,
    rot_sign: f32,
    legend_rgb: [f32; 3],
    glow: f32,
) {
    let y = top_y + 0.0012;

    // Subtle F / J tactile homing bar near the viewer-bottom (+Z) or cat-near (-Z) edge
    if matches!(spec.id, "f" | "j") {
        let bar_z = 0.66 * top_hd * rot_sign;
        let bar_hw = top_hw * 0.34;
        append_flat_stroke_quad(
            vertices,
            indices,
            model,
            nrm_mat,
            y,
            [cx - bar_hw, cz + bar_z],
            [cx + bar_hw, cz + bar_z],
            0.0018,
            legend_rgb,
            glow,
        );
    }

    if spec.label.is_empty() {
        return;
    }

    let is_lower_v = spec.label == "v";
    let chars: Vec<char> = spec.label.chars().collect();
    let count = chars.len();
    let (glyph_sx, glyph_sz, pitch_x, half_w) = if count == 1 {
        let s = if is_lower_v { 0.014 } else { 0.0175 };
        (s, s, 0.0, 0.0024)
    } else {
        let avail = (top_hw * 1.58).min(0.088);
        let pitch = avail / (count as f32);
        (pitch * 0.36, 0.0125, pitch, 0.0019)
    };

    let start_x = -(count.saturating_sub(1) as f32) * 0.5 * pitch_x;
    for (idx, ch) in chars.into_iter().enumerate() {
        let char_x = start_x + (idx as f32) * pitch_x;
        let segs = if is_lower_v {
            &[([-0.65, -0.4], [0.0, 0.45]), ([0.0, 0.45], [0.65, -0.4])][..]
        } else {
            glyph_strokes_2d(ch)
        };
        for &(a, b) in segs {
            let p0 = [
                cx + (char_x + a[0] * glyph_sx) * rot_sign,
                cz + (a[1] * glyph_sz) * rot_sign,
            ];
            let p1 = [
                cx + (char_x + b[0] * glyph_sx) * rot_sign,
                cz + (b[1] * glyph_sz) * rot_sign,
            ];
            append_flat_stroke_quad(
                vertices, indices, model, nrm_mat, y, p0, p1, half_w, legend_rgb, glow,
            );
        }
    }
}

fn append_keyboard_65_3d(
    vertices: &mut Vec<f32>,
    indices: &mut Vec<u16>,
    board_center_x: f32,
    orientation: KeyboardOrientation,
    white_keyboard: bool,
    mut activation_for_key: impl FnMut(&str) -> f32,
) {
    let board_mat = board_model_matrix_3d(board_center_x);
    let nrm_mat = normal_mat3_from_mat4(board_mat);

    let (chassis_top, chassis_side, bezel_top, plate_rgb) = if white_keyboard {
        (
            hex_rgb(0xE4E8F0),
            hex_rgb(0xC5CCD8),
            hex_rgb(0xF3F6FA),
            hex_rgb(0xAEB6C6),
        )
    } else {
        (
            hex_rgb(0x232732),
            hex_rgb(0x181B23),
            hex_rgb(0x2E3342),
            hex_rgb(0x12141B),
        )
    };

    // 1. Sculpted rounded outer chassis + raised top bezel + recessed dark switch plate
    append_rounded_slab(
        vertices,
        indices,
        board_mat,
        nrm_mat,
        CHASSIS_WIDTH_3D,
        CHASSIS_DEPTH_3D,
        0.0,
        CHASSIS_HEIGHT_3D - 0.008,
        0.048,
        chassis_top,
        chassis_side,
        0.24,
    );
    append_rounded_slab(
        vertices,
        indices,
        board_mat,
        nrm_mat,
        CHASSIS_WIDTH_3D - 0.016,
        CHASSIS_DEPTH_3D - 0.016,
        CHASSIS_HEIGHT_3D - 0.010,
        0.012,
        0.042,
        bezel_top,
        chassis_top,
        0.28,
    );
    append_rounded_slab(
        vertices,
        indices,
        board_mat,
        nrm_mat,
        CHASSIS_WIDTH_3D - 0.068,
        CHASSIS_DEPTH_3D - 0.064,
        SWITCH_PLATE_Y_3D,
        0.004,
        0.026,
        plate_rgb,
        plate_rgb,
        0.08,
    );

    // 2. All 66 beveled PBT frustum keycaps + 180°-orientable 3D legends & live glow
    let rot_sign = if orientation == KeyboardOrientation::Cat {
        -1.0
    } else {
        1.0
    };
    let warm_glow_top = hex_rgb(0xFFD664);
    let warm_glow_side = hex_rgb(0xF5A623);

    for spec in KEYBOARD_KEYS_65 {
        let (su_start, uw, srow) = screen_oriented_key_bounds(spec, orientation);
        let su_center = su_start + uw * 0.5;
        let r_center = (srow as f32) + 0.5;

        let cx = (su_center - KEY_GRID_65_UNITS * 0.5) * KEY_UNIT_3D;
        let cz = (r_center - (KEY_GRID_65_ROWS as f32) * 0.5) * KEY_UNIT_3D;

        let gap = 0.015_f32;
        let base_hw = ((uw * KEY_UNIT_3D - gap).max(0.05)) * 0.5;
        let base_hd = ((KEY_UNIT_3D - gap).max(0.05)) * 0.5;
        let bevel_inset = 0.011_f32;
        let top_hw = (base_hw - bevel_inset).max(0.018);
        let top_hd = (base_hd - bevel_inset).max(0.018);

        let act = activation_for_key(spec.id).clamp(0.0, 1.0);
        let press_depth = KEYCAP_PRESS_DEPTH_3D * act;
        let glow = act * 0.92;

        let (base_top, base_side, base_legend) = keycap_theme_colors(spec.accent, white_keyboard);
        let top_rgb = lerp3(base_top, warm_glow_top, act * 0.72);
        let side_rgb = lerp3(base_side, warm_glow_side, act * 0.65);
        let legend_rgb = if act > 0.35 && !white_keyboard && spec.accent != KeyAccent::Orange {
            lerp3(base_legend, hex_rgb(0x1E222B), act * 0.75)
        } else {
            base_legend
        };

        let y0 = KEYCAP_BASE_Y_3D - press_depth;
        append_beveled_keycap_frustum(
            vertices,
            indices,
            board_mat,
            nrm_mat,
            cx,
            y0,
            cz,
            base_hw,
            base_hd,
            top_hw,
            top_hd,
            KEYCAP_HEIGHT_3D,
            top_rgb,
            side_rgb,
            0.16,
            glow,
        );

        append_keycap_legend_3d(
            vertices,
            indices,
            board_mat,
            nrm_mat,
            spec,
            cx,
            y0 + KEYCAP_HEIGHT_3D,
            cz,
            top_hw,
            top_hd,
            rot_sign,
            legend_rgb,
            glow,
        );
    }
}

// ---------------------------------------------------------------------------
// 2. Tapered Aluminum Magic Trackpad & Cordless Wireless Mouse
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn append_magic_trackpad_3d(
    opaque_verts: &mut Vec<f32>,
    opaque_indices: &mut Vec<u16>,
    alpha_verts: &mut Vec<f32>,
    alpha_indices: &mut Vec<u16>,
    orientation: KeyboardOrientation,
    white_theme: bool,
    cursor_pos: [f32; 2],
    click_press: f32,
    accent_rgb: [f32; 3],
) {
    let pad_mat = trackpad_model_matrix_3d();
    let nrm_mat = normal_mat3_from_mat4(pad_mat);
    let press = click_press.clamp(0.0, 1.2);
    let depression = press * 0.010;

    let hw = TRACKPAD_WIDTH_3D * 0.5;
    let hd = TRACKPAD_DEPTH_3D * 0.5;
    let y_neg_z = (trackpad_wedge_top_y_at_z(-hd, orientation) - depression).max(0.004);
    let y_pos_z = (trackpad_wedge_top_y_at_z(hd, orientation) - depression).max(0.004);

    let (alu_rgb, glass_rgb, rail_rgb) = if white_theme {
        (hex_rgb(0xC6CDD8), hex_rgb(0xF5F7FB), hex_rgb(0x9BA5B5))
    } else {
        (hex_rgb(0x363D4C), hex_rgb(0x212632), hex_rgb(0x525C72))
    };

    // Tapered aluminum wedge body
    let top_slope_n = normalize3([0.0, TRACKPAD_DEPTH_3D, y_neg_z - y_pos_z]);
    let wedge_faces: [WedgeFaceQuad; 5] = [
        // Sloped top aluminum deck
        (
            top_slope_n,
            [
                [-hw, y_neg_z, -hd],
                [-hw, y_pos_z, hd],
                [hw, y_pos_z, hd],
                [hw, y_neg_z, -hd],
            ],
            alu_rgb,
            0.44,
        ),
        // +Z front wall
        (
            [0.0, 0.0, 1.0],
            [
                [-hw, 0.0, hd],
                [hw, 0.0, hd],
                [hw, y_pos_z, hd],
                [-hw, y_pos_z, hd],
            ],
            alu_rgb,
            0.42,
        ),
        // -Z back wall
        (
            [0.0, 0.0, -1.0],
            [
                [hw, 0.0, -hd],
                [-hw, 0.0, -hd],
                [-hw, y_neg_z, -hd],
                [hw, y_neg_z, -hd],
            ],
            alu_rgb,
            0.42,
        ),
        // +X right wall
        (
            [1.0, 0.0, 0.0],
            [
                [hw, 0.0, hd],
                [hw, 0.0, -hd],
                [hw, y_neg_z, -hd],
                [hw, y_pos_z, hd],
            ],
            alu_rgb,
            0.42,
        ),
        // -X left wall
        (
            [-1.0, 0.0, 0.0],
            [
                [-hw, 0.0, -hd],
                [-hw, 0.0, hd],
                [-hw, y_pos_z, hd],
                [-hw, y_neg_z, -hd],
            ],
            alu_rgb,
            0.42,
        ),
    ];

    for (nrm, quad, col, spec) in wedge_faces {
        let base = (opaque_verts.len() / PROP_VERTEX_FLOATS) as u16;
        for p in quad {
            push_transformed_vertex(opaque_verts, pad_mat, nrm_mat, p, nrm, col, spec, 0.0);
        }
        opaque_indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    // Frosted matte-glass touch surface inset slightly from aluminum chamfer
    let g_hw = hw - 0.012;
    let g_hd = hd - 0.012;
    let gy_neg = (trackpad_wedge_top_y_at_z(-g_hd, orientation) - depression) + TRACKPAD_GLASS_H_3D;
    let gy_pos = (trackpad_wedge_top_y_at_z(g_hd, orientation) - depression) + TRACKPAD_GLASS_H_3D;
    let glass_base = (opaque_verts.len() / PROP_VERTEX_FLOATS) as u16;
    for p in [
        [-g_hw, gy_neg, -g_hd],
        [-g_hw, gy_pos, g_hd],
        [g_hw, gy_pos, g_hd],
        [g_hw, gy_neg, -g_hd],
    ] {
        push_transformed_vertex(
            opaque_verts,
            pad_mat,
            nrm_mat,
            p,
            top_slope_n,
            glass_rgb,
            0.28,
            press * 0.15,
        );
    }
    opaque_indices.extend_from_slice(&[
        glass_base,
        glass_base + 1,
        glass_base + 2,
        glass_base,
        glass_base + 2,
        glass_base + 3,
    ]);

    // Anodized orientation rail bar along the elevated back edge (+Z in Cat mode, -Z in Viewer mode)
    let rail_z = match orientation {
        KeyboardOrientation::Cat => g_hd - 0.022,
        KeyboardOrientation::Viewer => -g_hd + 0.022,
    };
    let rail_y = (trackpad_wedge_top_y_at_z(rail_z, orientation) - depression)
        + TRACKPAD_GLASS_H_3D
        + 0.0012;
    append_flat_stroke_quad(
        opaque_verts,
        opaque_indices,
        pad_mat,
        nrm_mat,
        rail_y,
        [-g_hw * 0.62, rail_z],
        [g_hw * 0.62, rail_z],
        0.005,
        rail_rgb,
        0.0,
    );

    // Live glowing touch contact dot + click ripple halo at mirrored/direct touch coordinates
    let (u, v) = oriented_pointer_uv(orientation, cursor_pos);
    let tx = (u - 0.5) * (TRACKPAD_WIDTH_3D * TRACKPAD_USABLE_RATIO);
    let tz = (v - 0.5) * (TRACKPAD_DEPTH_3D * TRACKPAD_USABLE_RATIO);
    let ty =
        (trackpad_wedge_top_y_at_z(tz, orientation) - depression) + TRACKPAD_GLASS_H_3D + 0.002;
    let touch_world = mat4_transform_point3(pad_mat, [tx, ty, tz]);
    let touch_nrm = normalize3(mat3_mul_vec3(nrm_mat, top_slope_n));

    let dot_r = 0.024 + press * 0.008;
    let halo_r = 0.056 + press * 0.026;
    let dot_segs = 14_u16;
    let c_idx = push_prop_vertex(
        alpha_verts,
        touch_world,
        touch_nrm,
        [
            accent_rgb[0],
            accent_rgb[1],
            accent_rgb[2],
            (0.85 + press * 0.15).min(1.0),
        ],
        0.20,
        0.85,
    );
    let ring_base = (alpha_verts.len() / PROP_VERTEX_FLOATS) as u16;
    for i in 0..=dot_segs {
        let ang = (f32::from(i) / f32::from(dot_segs)) * TAU;
        let (sa, ca) = ang.sin_cos();
        let p = mat4_transform_point3(pad_mat, [tx + ca * dot_r, ty, tz + sa * dot_r]);
        push_prop_vertex(
            alpha_verts,
            p,
            touch_nrm,
            [accent_rgb[0], accent_rgb[1], accent_rgb[2], 0.45],
            0.15,
            0.70,
        );
    }
    let halo_base = (alpha_verts.len() / PROP_VERTEX_FLOATS) as u16;
    for i in 0..=dot_segs {
        let ang = (f32::from(i) / f32::from(dot_segs)) * TAU;
        let (sa, ca) = ang.sin_cos();
        let p = mat4_transform_point3(pad_mat, [tx + ca * halo_r, ty, tz + sa * halo_r]);
        push_prop_vertex(
            alpha_verts,
            p,
            touch_nrm,
            [accent_rgb[0], accent_rgb[1], accent_rgb[2], 0.0],
            0.0,
            0.40,
        );
    }
    for i in 0..dot_segs {
        alpha_indices.extend_from_slice(&[c_idx, ring_base + i + 1, ring_base + i]);
        let r0 = ring_base + i;
        let r1 = ring_base + i + 1;
        let h0 = halo_base + i;
        let h1 = halo_base + i + 1;
        alpha_indices.extend_from_slice(&[r0, r1, h0, r1, h1, h0]);
    }
}

fn append_wireless_mouse_3d(
    vertices: &mut Vec<f32>,
    indices: &mut Vec<u16>,
    orientation: KeyboardOrientation,
    white_theme: bool,
    cursor_pos: [f32; 2],
    click_press: f32,
    accent_rgb: [f32; 3],
) {
    let mat_model = mouse_mat_model_matrix_3d();
    let mat_nrm = normal_mat3_from_mat4(mat_model);

    // 1. Sleek angled desk mouse mat
    let (pad_top, pad_side) = if white_theme {
        (hex_rgb(0xCFD6E2), hex_rgb(0xA9B3C4))
    } else {
        (hex_rgb(0x181D27), hex_rgb(0x2B3344))
    };
    append_rounded_slab(
        vertices, indices, mat_model, mat_nrm, 0.58, 0.46, 0.0, 0.010, 0.044, pad_top, pad_side,
        0.10,
    );

    // 2. Oriented wireless mouse shell gliding across the mat
    let (u, v) = oriented_pointer_uv(orientation, cursor_pos);
    let travel_x = (u - 0.5) * 0.24;
    let travel_z = (v - 0.5) * 0.18;
    let press = click_press.clamp(0.0, 1.2);
    let mouse_yaw = match orientation {
        // Local +Z faces viewer (buttons & wheel toward viewer, palm heel at -Z toward cat)
        KeyboardOrientation::Cat => POINTER_TILT_YAW - 0.08,
        // Rotated 180°: local +Z faces away from viewer (-Z world), palm heel toward viewer
        KeyboardOrientation::Viewer => POINTER_TILT_YAW + PI - 0.08,
    };
    let click_pitch = match orientation {
        KeyboardOrientation::Cat => POINTER_TILT_PITCH + press * 0.085,
        KeyboardOrientation::Viewer => -POINTER_TILT_PITCH + press * 0.085,
    };
    let mouse_world_origin =
        mat4_transform_point3(mat_model, [travel_x, 0.010 - press * 0.008, travel_z]);
    let mouse_model = mat4_trs_yxz(
        mouse_world_origin,
        click_pitch,
        mouse_yaw,
        0.0,
        [1.0, 1.0 - press * 0.08, 1.0],
    );
    let mouse_nrm = normal_mat3_from_mat4(mouse_model);

    let (shell_top, shell_skirt, seam_rgb, wheel_base) = if white_theme {
        (
            hex_rgb(0xF7F8FB),
            hex_rgb(0xC9D0DC),
            hex_rgb(0x8C96A8),
            hex_rgb(0x525A6B),
        )
    } else {
        (
            hex_rgb(0x3A4354),
            hex_rgb(0x232935),
            hex_rgb(0x141820),
            hex_rgb(0x69748C),
        )
    };
    let active_glow = (press * 0.85).clamp(0.0, 0.95);
    let btn_tint = lerp3(shell_top, accent_rgb, (press * 0.55).clamp(0.0, 0.70));
    let wheel_rgb = lerp3(wheel_base, accent_rgb, (press * 0.75).clamp(0.0, 0.90));

    let mw = 0.112_f32;
    let mh = 0.086_f32;
    let ml = 0.156_f32;
    let rings = 10_u16;
    let sectors = 20_u16;
    let stride = sectors + 1;
    let dome_base = (vertices.len() / PROP_VERTEX_FLOATS) as u16;

    // Upper sculpted mouse dome (`phi in 0..PI/2`: `-Z` plump palm heel, `+Z` tapered button front)
    for r in 0..=rings {
        let phi = (f32::from(r) / f32::from(rings)) * (PI * 0.5);
        let (sin_p, cos_p) = phi.sin_cos();
        for s in 0..=sectors {
            let theta = (f32::from(s) / f32::from(sectors)) * TAU;
            let (sin_t, cos_t) = theta.sin_cos();
            let ux = sin_p * sin_t;
            let uy = cos_p;
            let uz = sin_p * cos_t;

            // Gentle ergonomic taper toward front buttons (+Z)
            let taper_w = 1.0 - 0.10 * uz;
            let taper_h = 1.0 - 0.14 * uz;
            let pos = [ux * mw * taper_w, 0.008 + uy * mh * taper_h, uz * ml];
            let nrm = normalize3([ux / mw, (uy / mh).max(0.08), uz / ml]);
            let col = if uz > 0.08 {
                btn_tint
            } else if uy < 0.22 {
                shell_skirt
            } else {
                shell_top
            };
            let v_glow = if uz > 0.08 { active_glow * 0.65 } else { 0.0 };
            push_transformed_vertex(
                vertices,
                mouse_model,
                mouse_nrm,
                pos,
                nrm,
                col,
                0.38,
                v_glow,
            );
        }
    }
    for r in 0..rings {
        for s in 0..sectors {
            let i00 = dome_base + r * stride + s;
            let i01 = i00 + 1;
            let i10 = i00 + stride;
            let i11 = i10 + 1;
            indices.extend_from_slice(&[i00, i01, i10, i01, i11, i10]);
        }
    }

    // Transverse & longitudinal T-split button seams on the forward (+Z) half
    let dome_y = |x: f32, z: f32| -> f32 {
        let zn = (z / ml).clamp(-0.98, 0.98);
        let hw_z = (mw * (1.0 - 0.10 * zn)).max(0.01);
        let rad_sq = (1.0 - (x / hw_z).powi(2) - zn * zn).max(0.0);
        0.008 + mh * (1.0 - 0.14 * zn) * rad_sq.sqrt()
    };
    append_transformed_box(
        vertices,
        indices,
        mouse_model,
        mouse_nrm,
        [0.0, dome_y(0.0, 0.01) + 0.002, 0.01],
        [mw * 0.88, 0.0025, 0.0035],
        seam_rgb,
        seam_rgb,
        0.05,
        0.0,
    );
    append_transformed_box(
        vertices,
        indices,
        mouse_model,
        mouse_nrm,
        [0.0, dome_y(0.0, ml * 0.48) + 0.002, ml * 0.48],
        [0.0032, 0.003, ml * 0.42],
        seam_rgb,
        seam_rgb,
        0.05,
        0.0,
    );

    // Tactile scroll wheel pill on forward button bridge (`+Z = +0.44 * ml`)
    let wheel_z = ml * 0.44;
    let wheel_y = dome_y(0.0, wheel_z) + 0.006;
    append_ellipsoid_3d(
        vertices,
        indices,
        mouse_model,
        mouse_nrm,
        [0.0, wheel_y, wheel_z],
        [0.012, 0.011, 0.028],
        8,
        12,
        wheel_rgb,
        0.26,
        active_glow,
    );
}

// ---------------------------------------------------------------------------
// 3. Visiting Guest 3D `CompanionProp`s (`Cushion`, `Book`, `Cafe`, `Scratcher`)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn append_ellipsoid_3d(
    vertices: &mut Vec<f32>,
    indices: &mut Vec<u16>,
    model: [f32; 16],
    nrm_mat: [f32; 9],
    center: [f32; 3],
    radii: [f32; 3],
    rings: u16,
    sectors: u16,
    rgb: [f32; 3],
    spec: f32,
    glow: f32,
) {
    let base = (vertices.len() / PROP_VERTEX_FLOATS) as u16;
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
            push_transformed_vertex(vertices, model, nrm_mat, pos, nrm, rgb, spec, glow);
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

#[allow(clippy::too_many_arguments)]
fn append_torus_3d(
    vertices: &mut Vec<f32>,
    indices: &mut Vec<u16>,
    model: [f32; 16],
    nrm_mat: [f32; 9],
    center: [f32; 3],
    major_rx: f32,
    major_rz: f32,
    tube_r: f32,
    major_segs: u16,
    minor_segs: u16,
    rgb: [f32; 3],
    spec: f32,
) {
    let base = (vertices.len() / PROP_VERTEX_FLOATS) as u16;
    let stride = minor_segs + 1;
    for i in 0..=major_segs {
        let u = (f32::from(i) / f32::from(major_segs)) * TAU;
        let (sin_u, cos_u) = u.sin_cos();
        let radial = normalize3([sin_u / major_rx.max(1e-4), 0.0, cos_u / major_rz.max(1e-4)]);
        let cx = center[0] + sin_u * major_rx;
        let cz = center[2] + cos_u * major_rz;

        for j in 0..=minor_segs {
            let v = (f32::from(j) / f32::from(minor_segs)) * TAU;
            let (sin_v, cos_v) = v.sin_cos();
            let nrm = normalize3([radial[0] * cos_v, sin_v, radial[2] * cos_v]);
            let pos = [
                cx + nrm[0] * tube_r,
                center[1] + nrm[1] * tube_r,
                cz + nrm[2] * tube_r,
            ];
            push_transformed_vertex(vertices, model, nrm_mat, pos, nrm, rgb, spec, 0.0);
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

/// Append `CompanionProp::Cushion`: plump plush floor pillow beneath the seated guest cat
/// with tufted top crown, piped welting seam ring, and central fabric button.
fn append_guest_cushion_3d(vertices: &mut Vec<f32>, indices: &mut Vec<u16>, accent_rgb: [f32; 3]) {
    let model = mat4_trs_yxz(
        [GUEST_CAT_WORLD_X, 0.048, 0.22],
        0.04,
        0.0,
        0.0,
        [1.0, 1.0, 1.0],
    );
    let nrm_mat = normal_mat3_from_mat4(model);

    let plush_main = lerp3(accent_rgb, [0.96, 0.94, 0.92], 0.24);
    let plush_top = lerp3(plush_main, [1.0, 1.0, 1.0], 0.28);
    let piping_rgb = lerp3(accent_rgb, [0.22, 0.20, 0.26], 0.35);

    // Sculpted squircle/mochi pillow body with gentle center dimple
    let rx = 0.82_f32;
    let ry = 0.115_f32;
    let rz = 0.62_f32;
    let rings = 14_u16;
    let sectors = 28_u16;
    let stride = sectors + 1;
    let base = (vertices.len() / PROP_VERTEX_FLOATS) as u16;

    for r in 0..=rings {
        let phi = (f32::from(r) / f32::from(rings)) * PI;
        let (sin_p, cos_p) = phi.sin_cos();
        for s in 0..=sectors {
            let theta = (f32::from(s) / f32::from(sectors)) * TAU;
            let (sin_t, cos_t) = theta.sin_cos();
            let ux = sin_p * sin_t;
            let uy = cos_p;
            let uz = sin_p * cos_t;

            // Plump rounded-pillow puff (`|cos|^0.85` fullness) + soft tufted center dip
            let radial = sin_p;
            let dimple = if uy > 0.0 {
                0.028 * (1.0 - radial).powi(2)
            } else {
                0.0
            };
            let y_flat = if uy < 0.0 { uy * 0.45 } else { uy };
            let pos = [ux * rx, y_flat * ry - dimple, uz * rz];
            let nrm = normalize3([ux / rx, (uy / ry) * 0.85, uz / rz]);
            let col = if uy > 0.38 { plush_top } else { plush_main };
            push_transformed_vertex(vertices, model, nrm_mat, pos, nrm, col, 0.08, 0.0);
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

    // Contrasting piped welting seam torus around pillow equator
    append_torus_3d(
        vertices,
        indices,
        model,
        nrm_mat,
        [0.0, 0.008, 0.0],
        rx * 0.99,
        rz * 0.99,
        0.016,
        28,
        8,
        piping_rgb,
        0.12,
    );
}

/// Append `CompanionProp::Book`: open angled hardcover book with curved cream paper pages,
/// ruled text lines, and a crimson silk ribbon bookmark.
fn append_guest_book_3d(vertices: &mut Vec<f32>, indices: &mut Vec<u16>) {
    let book_mat = mat4_trs_yxz(
        [GUEST_CAT_WORLD_X, 0.026, 0.95],
        0.11,
        -0.02,
        0.0,
        [1.0, 1.0, 1.0],
    );

    let cover_rgb = hex_rgb(0x3E4C63);
    let cover_edge = hex_rgb(0x1E293B);
    let spine_rgb = hex_rgb(0x273449);
    let page_cream = hex_rgb(0xFFFBEB);
    let page_edge = hex_rgb(0xE6DEC8);
    let ink_line = hex_rgb(0xCBD5E1);
    let ribbon_rgb = hex_rgb(0xF43F5E);

    // Central hardcover spine ridge
    let book_nrm = normal_mat3_from_mat4(book_mat);
    append_transformed_box(
        vertices,
        indices,
        book_mat,
        book_nrm,
        [0.0, 0.010, 0.0],
        [0.045, 0.012, 0.255],
        spine_rgb,
        cover_edge,
        0.20,
        0.0,
    );

    // Left & right angled hardcover boards + arched cream page blocks
    for side in [-1.0_f32, 1.0] {
        let wing_mat = mat4_trs_yxz(
            [GUEST_CAT_WORLD_X, 0.026, 0.95],
            0.11,
            -0.02,
            -side * 0.075,
            [1.0, 1.0, 1.0],
        );
        let wing_nrm = normal_mat3_from_mat4(wing_mat);

        // Hardcover board
        append_transformed_box(
            vertices,
            indices,
            wing_mat,
            wing_nrm,
            [side * 0.305, 0.012, 0.0],
            [0.295, 0.010, 0.250],
            cover_rgb,
            cover_edge,
            0.22,
            0.0,
        );

        // Sculpted arched paper page block (`8` span slices from spine gutter `0.012` to outer edge `0.565`)
        let steps = 8_u16;
        let z_half = 0.228_f32;
        let arch_y = |u: f32| -> f32 {
            // Rises gracefully out of the spine gutter and settles softly toward outer margin
            0.024 + 0.036 * (u * PI * 0.88).sin() * (1.0 - 0.18 * u)
        };
        let page_x = |u: f32| -> f32 { side * lerp(0.014, 0.565, u) };

        let top_base = (vertices.len() / PROP_VERTEX_FLOATS) as u16;
        for i in 0..=steps {
            let u = f32::from(i) / f32::from(steps);
            let x = page_x(u);
            let y = arch_y(u);
            let du = 0.04_f32;
            let dx = page_x((u + du).min(1.0)) - page_x((u - du).max(0.0));
            let dy = arch_y((u + du).min(1.0)) - arch_y((u - du).max(0.0));
            let nrm = if side > 0.0 {
                normalize3([-dy, dx, 0.0])
            } else {
                normalize3([dy, -dx, 0.0])
            };
            push_transformed_vertex(
                vertices,
                wing_mat,
                wing_nrm,
                [x, y, -z_half],
                nrm,
                page_cream,
                0.06,
                0.0,
            );
            push_transformed_vertex(
                vertices,
                wing_mat,
                wing_nrm,
                [x, y, z_half],
                nrm,
                page_cream,
                0.06,
                0.0,
            );
        }
        for i in 0..steps {
            let b0 = top_base + i * 2;
            let f0 = b0 + 1;
            let b1 = b0 + 2;
            let f1 = b0 + 3;
            if side > 0.0 {
                indices.extend_from_slice(&[b0, f0, b1, f0, f1, b1]);
            } else {
                indices.extend_from_slice(&[b0, b1, f0, f0, b1, f1]);
            }
        }

        // Front/back/outer paper block thickness walls
        append_transformed_box(
            vertices,
            indices,
            wing_mat,
            wing_nrm,
            [side * 0.290, 0.028, 0.0],
            [0.274, 0.011, z_half - 0.002],
            page_cream,
            page_edge,
            0.05,
            0.0,
        );

        // 4 subtle ruled ink lines across each open page
        for row in 0..4 {
            let z_line = -0.13 + (row as f32) * 0.085;
            let u_mid = 0.50;
            let y_line = arch_y(u_mid) + 0.0025;
            append_flat_stroke_quad(
                vertices,
                indices,
                wing_mat,
                wing_nrm,
                y_line,
                [side * 0.08, z_line],
                [side * 0.49, z_line],
                0.004,
                ink_line,
                0.0,
            );
        }
    }

    // Crimson silk ribbon bookmark down the central spine crease + tail peeking out front
    append_transformed_box(
        vertices,
        indices,
        book_mat,
        book_nrm,
        [0.0, 0.036, 0.035],
        [0.016, 0.003, 0.265],
        ribbon_rgb,
        ribbon_rgb,
        0.16,
        0.0,
    );
}

/// Append `CompanionProp::Cafe`: walnut saucer, sculpted cream ceramic mug with C-handle,
/// dark-roast espresso/latte liquid + foam heart dot, and rising translucent curling steam wisps.
fn append_guest_cafe_3d(
    opaque_verts: &mut Vec<f32>,
    opaque_indices: &mut Vec<u16>,
    alpha_verts: &mut Vec<f32>,
    alpha_indices: &mut Vec<u16>,
    steam_phase: f32,
) {
    let cafe_pos = [GUEST_CAT_WORLD_X + 0.40, 0.012, 0.86];
    let model = mat4_trs_yxz(cafe_pos, 0.04, 0.15, 0.0, [1.0, 1.0, 1.0]);
    let nrm_mat = normal_mat3_from_mat4(model);

    let saucer_rgb = hex_rgb(0x8B5A2B);
    let saucer_rim = hex_rgb(0xA6703D);
    let ceramic_rgb = hex_rgb(0xFFF7ED);
    let ceramic_inner = hex_rgb(0xEADFD2);
    let coffee_rgb = hex_rgb(0x6F3E1E);
    let foam_rgb = hex_rgb(0xFBF2E6);

    // 1. Turned walnut coaster / saucer (`Lathe` profile)
    let saucer_profile: &[(f32, f32)] = &[
        (0.000, 0.000),
        (0.110, 0.000),
        (0.175, 0.016),
        (0.185, 0.028),
        (0.168, 0.032),
        (0.105, 0.014),
        (0.000, 0.014),
    ];
    append_lathe_prop_3d(
        opaque_verts,
        opaque_indices,
        model,
        nrm_mat,
        saucer_profile,
        24,
        saucer_rgb,
        saucer_rim,
        0.24,
    );

    // 2. Sculpted cream ceramic mug (`Lathe` outer wall + lip + recessed inner wall down to coffee level)
    let mug_profile: &[(f32, f32)] = &[
        (0.000, 0.015),
        (0.095, 0.015),
        (0.112, 0.055),
        (0.120, 0.135),
        (0.124, 0.205),
        (0.116, 0.214),
        (0.104, 0.206),
        (0.102, 0.176),
    ];
    append_lathe_prop_3d(
        opaque_verts,
        opaque_indices,
        model,
        nrm_mat,
        mug_profile,
        24,
        ceramic_rgb,
        ceramic_inner,
        0.42,
    );

    // 3. Espresso / latte liquid disc + cute cream latte-art foam heart/dot
    append_ellipsoid_3d(
        opaque_verts,
        opaque_indices,
        model,
        nrm_mat,
        [0.0, 0.178, 0.0],
        [0.103, 0.006, 0.103],
        6,
        18,
        coffee_rgb,
        0.34,
        0.0,
    );
    append_ellipsoid_3d(
        opaque_verts,
        opaque_indices,
        model,
        nrm_mat,
        [-0.012, 0.183, 0.008],
        [0.036, 0.004, 0.030],
        5,
        12,
        foam_rgb,
        0.14,
        0.0,
    );

    // 4. Curved C-shaped ceramic mug handle on `+X` side
    let handle_steps = 12_usize;
    let mut handle_pts = Vec::with_capacity(handle_steps);
    for i in 0..handle_steps {
        let t = (i as f32) / ((handle_steps - 1) as f32);
        let ang = lerp(-PI * 0.46, PI * 0.46, t);
        let (sa, ca) = ang.sin_cos();
        handle_pts.push([0.112 + ca * 0.064, 0.115 + sa * 0.060, 0.0]);
    }
    append_tube_prop_3d(
        opaque_verts,
        opaque_indices,
        model,
        nrm_mat,
        &handle_pts,
        8,
        |_| 0.014,
        [ceramic_rgb[0], ceramic_rgb[1], ceramic_rgb[2], 1.0],
        0.40,
    );

    // 5. Two subtle rising translucent curling steam wisps above the mug (`alpha` pass)
    for wisp_idx in 0..2 {
        let p_off = steam_phase + (wisp_idx as f32) * PI;
        let x_base = if wisp_idx == 0 { -0.024 } else { 0.026 };
        let steps = 10_usize;
        let mut steam_pts = Vec::with_capacity(steps);
        for i in 0..steps {
            let t = (i as f32) / ((steps - 1) as f32);
            let curl_x = x_base + (p_off + t * 4.2).sin() * (0.014 + 0.016 * t);
            let curl_z = (p_off * 0.8 + t * 3.6).cos() * 0.012;
            let y = 0.220 + t * 0.165;
            steam_pts.push([curl_x, y, curl_z]);
        }
        append_tube_prop_3d(
            alpha_verts,
            alpha_indices,
            model,
            nrm_mat,
            &steam_pts,
            6,
            |t| 0.008 + 0.010 * (t * PI).sin(),
            [0.97, 0.98, 1.0, 0.24],
            0.0,
        );
    }
}

/// Append `CompanionProp::Scratcher`: warm oak/kraft framed cat scratcher lounge board
/// with 3D corrugated honeycomb ridges beneath the seated guest cat.
fn append_guest_scratcher_3d(vertices: &mut Vec<f32>, indices: &mut Vec<u16>) {
    let model = mat4_trs_yxz(
        [GUEST_CAT_WORLD_X, 0.004, 0.24],
        0.04,
        0.0,
        0.0,
        [1.0, 1.0, 1.0],
    );
    let nrm_mat = normal_mat3_from_mat4(model);

    let frame_top = hex_rgb(0xCE9B66);
    let frame_side = hex_rgb(0x9C6B3B);
    let pad_base = hex_rgb(0x9E6F43);
    let ridge_crest = hex_rgb(0xBF8E5E);
    let ridge_side = hex_rgb(0x7D532D);

    // Outer kraft/oak lounge board frame + recessed inner bed
    append_rounded_slab(
        vertices, indices, model, nrm_mat, 1.68, 1.06, 0.0, 0.052, 0.075, frame_top, frame_side,
        0.16,
    );
    append_rounded_slab(
        vertices, indices, model, nrm_mat, 1.48, 0.88, 0.048, 0.006, 0.045, pad_base, ridge_side,
        0.05,
    );

    // 13 physical 3D corrugated cardboard ridges running across the scratcher lounge pad
    let ridge_count = 13_usize;
    for i in 0..ridge_count {
        let t = (i as f32) / ((ridge_count - 1) as f32);
        let z = lerp(-0.38, 0.38, t);
        append_transformed_box(
            vertices,
            indices,
            model,
            nrm_mat,
            [0.0, 0.058, z],
            [0.71, 0.0055, 0.017],
            ridge_crest,
            ridge_side,
            0.04,
            0.0,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn append_lathe_prop_3d(
    vertices: &mut Vec<f32>,
    indices: &mut Vec<u16>,
    model: [f32; 16],
    nrm_mat: [f32; 9],
    profile: &[(f32, f32)],
    sectors: u16,
    outer_rgb: [f32; 3],
    rim_rgb: [f32; 3],
    spec: f32,
) {
    let rings = profile.len();
    if rings < 2 || sectors < 3 {
        return;
    }
    let base = (vertices.len() / PROP_VERTEX_FLOATS) as u16;
    let stride = sectors + 1;

    for (r_idx, &(rad, y)) in profile.iter().enumerate() {
        let prev = profile[r_idx.saturating_sub(1)];
        let next = profile[(r_idx + 1).min(rings - 1)];
        let dr = next.0 - prev.0;
        let dy = next.1 - prev.1;
        let col = if r_idx + 2 >= rings {
            rim_rgb
        } else {
            outer_rgb
        };

        for s_idx in 0..=sectors {
            let theta = (f32::from(s_idx) / f32::from(sectors)) * TAU;
            let (sin_t, cos_t) = theta.sin_cos();
            let pos = [rad * sin_t, y, rad * cos_t];
            let local_nrm = if rad <= 1e-5 {
                if r_idx == 0 {
                    [0.0, -1.0, 0.0]
                } else {
                    [0.0, 1.0, 0.0]
                }
            } else {
                normalize3([dy * sin_t, -dr, dy * cos_t])
            };
            push_transformed_vertex(vertices, model, nrm_mat, pos, local_nrm, col, spec, 0.0);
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

#[allow(clippy::too_many_arguments)]
fn append_tube_prop_3d<F>(
    vertices: &mut Vec<f32>,
    indices: &mut Vec<u16>,
    model: [f32; 16],
    nrm_mat: [f32; 9],
    pts: &[[f32; 3]],
    radial_segs: u16,
    radius_fn: F,
    rgba: [f32; 4],
    spec: f32,
) where
    F: Fn(f32) -> f32,
{
    let n = pts.len();
    if n < 2 || radial_segs < 3 {
        return;
    }
    let base = (vertices.len() / PROP_VERTEX_FLOATS) as u16;
    let stride = radial_segs + 1;

    let t0 = normalize3(sub3(pts[1], pts[0]));
    let ref_up = if t0[1].abs() < 0.88 {
        [0.0, 1.0, 0.0]
    } else {
        [0.0, 0.0, 1.0]
    };
    let mut b_vec = normalize3(cross3(t0, ref_up));
    let mut n_vec = normalize3(cross3(b_vec, t0));

    for (i, &p) in pts.iter().enumerate() {
        let tangent = if i == 0 {
            t0
        } else if i + 1 == n {
            normalize3(sub3(pts[n - 1], pts[n - 2]))
        } else {
            normalize3(sub3(pts[i + 1], pts[i - 1]))
        };
        let projected = sub3(n_vec, scale3(tangent, dot3(n_vec, tangent)));
        n_vec = if dot3(projected, projected) > 1e-8 {
            normalize3(projected)
        } else {
            normalize3(cross3([1.0, 0.0, 0.0], tangent))
        };
        b_vec = normalize3(cross3(tangent, n_vec));

        let along = (i as f32) / ((n - 1) as f32);
        let rad = radius_fn(along).max(0.001);
        let fade = if rgba[3] < 0.999 {
            (along * PI).sin().max(0.12)
        } else {
            1.0
        };

        for j in 0..=radial_segs {
            let theta = (f32::from(j) / f32::from(radial_segs)) * TAU;
            let (sin_a, cos_a) = theta.sin_cos();
            let ring_nrm = normalize3(add3(scale3(n_vec, cos_a), scale3(b_vec, sin_a)));
            let local_pos = add3(p, scale3(ring_nrm, rad));
            let wp = mat4_transform_point3(model, local_pos);
            let wn = normalize3(mat3_mul_vec3(nrm_mat, ring_nrm));
            push_prop_vertex(
                vertices,
                wp,
                wn,
                [rgba[0], rgba[1], rgba[2], rgba[3] * fade],
                spec,
                0.0,
            );
        }
    }

    for i in 0..((n - 1) as u16) {
        for j in 0..radial_segs {
            let i00 = base + i * stride + j;
            let i01 = i00 + 1;
            let i10 = i00 + stride;
            let i11 = i10 + 1;
            indices.extend_from_slice(&[i00, i10, i01, i01, i10, i11]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::egl3d::mesh::length3;
    use kurocat_core::PetState;

    fn assert_props_buffer_valid(label: &str, buf: &PropsMeshBuffer3d, expect_opaque: bool) {
        assert_eq!(buf.vertices.len() % PROP_VERTEX_FLOATS, 0);
        assert_eq!(buf.indices.len() % 3, 0);

        let vert_count = buf.vertex_count();
        if expect_opaque {
            assert!(
                buf.opaque_range.vertex_count > 0 && buf.opaque_range.index_count > 0,
                "{label}: expected non-empty opaque_range, got {:?}",
                buf.opaque_range
            );
        } else {
            assert_eq!(
                buf.opaque_range.index_count, 0,
                "{label}: expected empty opaque_range in pure mode"
            );
        }

        for v_idx in 0..vert_count {
            let b = v_idx * PROP_VERTEX_FLOATS;
            let s = &buf.vertices[b..b + PROP_VERTEX_FLOATS];
            for (k, &val) in s.iter().enumerate() {
                assert!(
                    val.is_finite(),
                    "{label}: non-finite float at vertex {v_idx} scalar {k}: {val}"
                );
            }
            let n = [s[3], s[4], s[5]];
            let n_len = length3(n);
            assert!(
                (n_len - 1.0).abs() < 1e-3,
                "{label}: non-unit normal at vertex {v_idx}: {n:?} (len={n_len})"
            );
            for &c in &s[6..10] {
                assert!(
                    (0.0..=1.0).contains(&c),
                    "{label}: out-of-range color/alpha {c} at vertex {v_idx}"
                );
            }
        }

        for (range_name, range) in [("opaque", buf.opaque_range), ("alpha", buf.alpha_range)] {
            if range.index_count == 0 {
                continue;
            }
            assert_eq!(range.index_count % 3, 0);
            let start = range.first_index as usize;
            let end = start + (range.index_count as usize);
            assert!(end <= buf.indices.len());
            let v_min = range.first_vertex;
            let v_max = range.first_vertex + range.vertex_count;
            for &idx in &buf.indices[start..end] {
                let iu = idx as usize;
                assert!(
                    iu >= v_min && iu < v_max && iu < vert_count,
                    "{label}/{range_name}: index {iu} outside [{v_min}, {v_max}) (total {vert_count})"
                );
            }
        }
    }

    #[test]
    fn keyboard_65_cat_vs_viewer_mirrors_rows_columns_180_deg_legends_accents_and_tail_targets() {
        let cat_keys = evaluate_keyboard_65_layout_3d(
            MAIN_KEYBOARD_CENTER_X,
            KeyboardOrientation::Cat,
            false,
            |_| 0.0,
        );
        let viewer_keys = evaluate_keyboard_65_layout_3d(
            MAIN_KEYBOARD_CENTER_X,
            KeyboardOrientation::Viewer,
            false,
            |_| 0.0,
        );
        assert_eq!(cat_keys.len(), KEYBOARD_KEYS_65.len());
        assert_eq!(viewer_keys.len(), KEYBOARD_KEYS_65.len());

        let find_key = |list: &[KeycapLayoutEntry3d], id: &str| -> KeycapLayoutEntry3d {
            *list.iter().find(|k| k.id == id).expect(id)
        };

        // 1. In Cat orientation (default): Spacebar row is closest to cat paws (-Z),
        //    Esc/number row is closest to viewer (+Z), and columns mirror horizontally!
        let cat_space = find_key(&cat_keys, "space");
        let cat_esc = find_key(&cat_keys, "esc");
        let cat_enter = find_key(&cat_keys, "enter");
        let view_space = find_key(&viewer_keys, "space");
        let view_esc = find_key(&viewer_keys, "esc");
        let view_enter = find_key(&viewer_keys, "enter");

        assert_eq!(cat_space.screen_row, 0);
        assert_eq!(cat_esc.screen_row, 4);
        assert!(
            cat_space.world_top_center[2] < cat_esc.world_top_center[2] - 0.40,
            "Cat mode must place Spacebar closer to cat (-Z) than Esc (+Z): space={:?} esc={:?}",
            cat_space.world_top_center,
            cat_esc.world_top_center
        );
        assert!(
            view_space.world_top_center[2] > view_esc.world_top_center[2] + 0.40,
            "Viewer mode must place Esc at back (-Z) and Spacebar toward viewer (+Z)"
        );
        assert!(
            cat_esc.local_center[0] > 0.70 && view_esc.local_center[0] < -0.70,
            "Esc column must mirror from viewer-left (-X) to viewer-right (+X) in Cat mode"
        );
        assert!(
            cat_enter.local_center[0] < -0.60 && view_enter.local_center[0] > 0.60,
            "Enter column must mirror from viewer-right (+X) to viewer-left (-X) in Cat mode"
        );

        // 2. Every non-blank keycap legend rotates 180° (`(dx, dz) -> (-dx, -dz)`) between Cat and Viewer!
        for (ck, vk) in cat_keys.iter().zip(viewer_keys.iter()) {
            assert!(ck.legend_rotated_180 && !vk.legend_rotated_180);
            if !ck.label.is_empty() {
                let (ca, cb) = ck
                    .first_legend_stroke_local
                    .expect("non-empty keycap must have 3D legend stroke");
                let (va, vb) = vk
                    .first_legend_stroke_local
                    .expect("non-empty keycap must have 3D legend stroke");
                assert!(
                    (ca[0] + va[0]).abs() < 1e-6
                        && (ca[1] + va[1]).abs() < 1e-6
                        && (cb[0] + vb[0]).abs() < 1e-6
                        && (cb[1] + vb[1]).abs() < 1e-6,
                    "key `{}` legend stroke must rotate 180° between Cat ({ca:?}->{cb:?}) and Viewer ({va:?}->{vb:?})",
                    ck.id
                );
            }
        }

        // 3. Warm orange gamer accents (`W`, `A`, `S`, `D`, `Enter`) + dark vs white theme + live depression/glow
        for orange_id in ["w", "a", "s", "d", "enter"] {
            let k = find_key(&cat_keys, orange_id);
            assert_eq!(k.accent, KeyAccent::Orange);
            assert!(
                k.top_rgb[0] > 0.85 && k.top_rgb[0] > k.top_rgb[2] + 0.50,
                "expected warm orange gamer keycap on `{orange_id}`, got {:?}",
                k.top_rgb
            );
        }
        let white_keys = evaluate_keyboard_65_layout_3d(
            MAIN_KEYBOARD_CENTER_X,
            KeyboardOrientation::Cat,
            true,
            |id| if id == "f" { 1.0 } else { 0.0 },
        );
        let dark_g = find_key(&cat_keys, "g");
        let white_g = find_key(&white_keys, "g");
        let pressed_f = find_key(&white_keys, "f");
        assert!(
            white_g.top_rgb[0] > dark_g.top_rgb[0] + 0.50,
            "whiteKeyboard theme must brighten normal keycaps ({:?} vs {:?})",
            white_g.top_rgb,
            dark_g.top_rgb
        );
        assert!(
            (pressed_f.press_depth - KEYCAP_PRESS_DEPTH_3D).abs() < 1e-5 && pressed_f.glow > 0.85,
            "pressed keycap must physically depress and glow warmly: {pressed_f:?}"
        );

        // 4. Tail-key target coordinates: Spacebar tail target lands on viewer-right end (+X) of Spacebar
        let space_spec = resolve_65_key_spec("Space");
        let paw_space_3d = keycap_world_target_3d(space_spec, KeyboardOrientation::Cat, false);
        let tail_space_3d = keycap_world_target_3d(space_spec, KeyboardOrientation::Cat, true);
        assert!(
            tail_space_3d[0] > paw_space_3d[0] + 0.15,
            "tail Spacebar target ({tail_space_3d:?}) must land on right-hip side of Spacebar center ({paw_space_3d:?})"
        );
    }

    #[test]
    fn tapered_magic_trackpad_and_wireless_mouse_mirror_orientation_and_travel_and_depress_on_click(
    ) {
        // 1. Magic Trackpad: wedge slopes up from cat (-Z) to viewer (+Z) in Cat mode, and flips in Viewer mode;
        //    touch travel mirrors 180° around center!
        let tp_cat_tl =
            evaluate_pointer_layout_3d(true, KeyboardOrientation::Cat, [0.15, 0.20], 0.0);
        let tp_cat_br =
            evaluate_pointer_layout_3d(true, KeyboardOrientation::Cat, [0.85, 0.80], 1.0);
        let tp_view_tl =
            evaluate_pointer_layout_3d(true, KeyboardOrientation::Viewer, [0.15, 0.20], 0.0);

        assert!(
            tp_cat_tl.wedge_cat_edge_height < tp_cat_tl.wedge_viewer_edge_height,
            "Cat-facing Magic Trackpad must present slim wrist edge toward cat (-Z)"
        );
        assert!(
            tp_view_tl.wedge_cat_edge_height > tp_view_tl.wedge_viewer_edge_height,
            "Viewer-facing Magic Trackpad must present slim wrist edge toward viewer (+Z)"
        );
        assert!(
            tp_cat_tl.world_target[0] > tp_view_tl.world_target[0] + 0.15
                && tp_cat_tl.world_target[2] > tp_view_tl.world_target[2] + 0.10,
            "Cat-facing trackpad touch coordinates must mirror 180° vs Viewer-facing ({:?} vs {:?})",
            tp_cat_tl.world_target,
            tp_view_tl.world_target
        );
        assert!(
            tp_cat_br.click_depression > 0.008,
            "clicked Magic Trackpad must depress tactilely"
        );

        // 2. Wireless Mouse: buttons/wheel face viewer (+Z) in Cat mode and away (-Z) in Viewer mode,
        //    with mirrored cursor travel and click depression!
        let ms_cat_tl =
            evaluate_pointer_layout_3d(false, KeyboardOrientation::Cat, [0.10, 0.15], 0.0);
        let ms_view_tl =
            evaluate_pointer_layout_3d(false, KeyboardOrientation::Viewer, [0.10, 0.15], 0.0);
        let ms_clicked =
            evaluate_pointer_layout_3d(false, KeyboardOrientation::Cat, [0.50, 0.50], 1.0);

        assert_eq!(ms_cat_tl.mouse_buttons_dir_z, 1.0);
        assert_eq!(ms_view_tl.mouse_buttons_dir_z, -1.0);
        assert!(
            ms_cat_tl.shell_center_world[0] > ms_view_tl.shell_center_world[0] + 0.12
                && ms_cat_tl.shell_center_world[2] > ms_view_tl.shell_center_world[2] + 0.08,
            "Cat-facing wireless mouse travel must mirror 180° vs Viewer-facing ({:?} vs {:?})",
            ms_cat_tl.shell_center_world,
            ms_view_tl.shell_center_world
        );
        assert!(ms_clicked.click_depression > 0.012);
    }

    #[test]
    fn pure_mode_toggles_peripheral_visibility_and_all_six_guest_companion_props_produce_valid_geometry(
    ) {
        let mut buf = PropsMeshBuffer3d::with_capacity();

        // 1. Main scene: desk mode (mouse & trackpad, dark & white) vs `pure` peripheral-free mode
        for trackpad in [false, true] {
            for white_kb in [false, true] {
                for orient in [KeyboardOrientation::Cat, KeyboardOrientation::Viewer] {
                    let mut pet = PetState::new("calico");
                    pet.on_key_down("KeyW", Some(PawSide::Left));
                    pet.on_mouse_click();
                    pet.tick(0.03);
                    let scene = RenderScene::Main(
                        MainPetScene::new(pet)
                            .with_trackpad_enabled(trackpad)
                            .with_white_keyboard(white_kb)
                            .with_keyboard_orientation(orient),
                    );
                    build_scene_props_mesh_3d(&scene, &mut buf);
                    assert!(buf.has_keyboard && buf.has_pointer);
                    assert_props_buffer_valid("main_desk_3d", &buf, true);
                }
            }
        }

        let pure_main = RenderScene::Main(
            MainPetScene::new(PetState::new("black")).with_desk_peripherals_hidden(true),
        );
        build_scene_props_mesh_3d(&pure_main, &mut buf);
        assert!(!buf.has_keyboard && !buf.has_pointer);
        assert_props_buffer_valid("main_pure_3d", &buf, false);

        // 2. All 6 visiting Guest `CompanionProp`s produce valid finite geometry & unit normals!
        for prop in CompanionProp::ALL {
            let mut guest = GuestPetState::new("KC-7K9M3P2", "糯米", "ragdoll", true);
            guest.set_prop(prop);
            guest.on_remote_key_pulse();
            guest.tick(0.04);

            let guest_scene = RenderScene::Guest(GuestPetScene::new(guest.clone()));
            build_scene_props_mesh_3d(&guest_scene, &mut buf);
            assert_eq!(buf.guest_prop, Some(prop));
            let expect_opaque = prop != CompanionProp::Pure;
            assert_props_buffer_valid(prop.as_wire_str(), &buf, expect_opaque);

            if prop == CompanionProp::Keyboard {
                // Verify Guest Typing Feedback visibly depresses & illuminates guest 3D keycaps!
                let active_keys = evaluate_keyboard_65_layout_3d(
                    GUEST_KEYBOARD_CENTER_X,
                    KeyboardOrientation::Cat,
                    false,
                    |id| resolve_keycap_activation_guest(&guest, KeyboardOrientation::Cat, id),
                );
                assert!(
                    active_keys
                        .iter()
                        .any(|k| k.glow > 0.35 && k.press_depth > 0.008),
                    "Guest CompanionProp::Keyboard must glow & depress when typing_badge_alpha > 0"
                );
            }
        }
    }
}
