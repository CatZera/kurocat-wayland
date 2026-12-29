//! Procedural 2D KuroCat, desk peripherals, companion props, bubbles, and `Guest Typing Feedback`
//! driven by [`CatPose`] (ADR 0008) and rendered cleanly at arbitrary fractional scales with `tiny-skia`.

use std::collections::BTreeSet;
use std::f32::consts::{PI, TAU};

use kurocat_core::animation::GUEST_TYPING_BADGE_DURATION_SECS;
use kurocat_core::keyboard::{
    resolve_65_key_spec, screen_oriented_key_bounds, screen_oriented_key_uv, KeyAccent,
    KEYBOARD_KEYS_65, KEY_GRID_65_ROWS, KEY_GRID_65_UNITS,
};
use kurocat_core::{
    builtin_accessory_meta, parse_hex_rgb_u8, BreedPalette, BreedPattern, CatPose, CollarColor,
    CompanionProp, FloatingKeyBubble, GuestPetState, KeyboardOrientation, NameTagMaterial, PawSide,
    PetExpression, PetState, Rgba, SpeechBubble, WardrobeSlot, WardrobeState, CANONICAL_CAT_HEIGHT,
    CANONICAL_CAT_TOP_Y,
};
use tiny_skia::{
    BlendMode, Color, FillRule, FilterQuality, GradientStop, LineCap, LineJoin, LinearGradient,
    Mask, Paint, Path, PathBuilder, Pixmap, PixmapPaint, Point, RadialGradient, SpreadMode, Stroke,
    Transform,
};

use crate::hit_mask::AnalyticPrimitive;
use crate::renderer::{
    GuestPetScene, GuestTypingExt, HitZone, InlineChatCompose, LogicalRect, MainPetScene,
    RenderScene,
};
use crate::sticker2d::{evaluate_sidecar_anim_2d, CachedSticker2dAsset, Sticker2dCache};
use crate::text::{PhysicalClipRect, TextDrawParams, TextEngine};

/// Canonical design canvas width (logical pixels at `1.0x` scale).
pub const CANONICAL_LOGICAL_WIDTH: f32 = 315.0;

/// Canonical design canvas height (logical pixels at `1.0x` scale).
pub const CANONICAL_LOGICAL_HEIGHT: f32 = 330.0;

/// Canonical design rectangle for the `Guest Typing Feedback` pill badge (`#vg-typing-badge`).
///
/// Strictly inside `315 x 330` with generous margin from all edges and corners.
pub const TYPING_BADGE_DESIGN_RECT: DesignRect = DesignRect {
    x: 206.0,
    y: 248.0,
    w: 86.0,
    h: 24.0,
};

/// Floating-point rectangle in canonical `315 x 330` design space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DesignRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl DesignRect {
    #[inline]
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    #[inline]
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

/// Uniform aspect-preserving transform mapping canonical `315 x 330` design coordinates
/// to Wayland logical coordinates and physical `Pixmap` coordinates.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ViewportTransform {
    pub logical_fit: f32,
    pub logical_offset_x: f32,
    pub logical_offset_y: f32,
    pub px_scale_x: f32,
    pub px_scale_y: f32,
    pub surf_w: u32,
    pub surf_h: u32,
}

impl ViewportTransform {
    pub fn new(logical_w: f32, logical_h: f32, physical_w: u32, physical_h: u32) -> Self {
        let lw = logical_w.max(1.0);
        let lh = logical_h.max(1.0);
        let fit = (lw / CANONICAL_LOGICAL_WIDTH)
            .min(lh / CANONICAL_LOGICAL_HEIGHT)
            .max(0.01);
        let offset_x = (lw - CANONICAL_LOGICAL_WIDTH * fit) * 0.5;
        let offset_y = (lh - CANONICAL_LOGICAL_HEIGHT * fit) * 0.5;
        let px_scale_x = (physical_w.max(1) as f32) / lw;
        let px_scale_y = (physical_h.max(1) as f32) / lh;

        Self {
            logical_fit: fit,
            logical_offset_x: offset_x,
            logical_offset_y: offset_y,
            px_scale_x,
            px_scale_y,
            surf_w: physical_w,
            surf_h: physical_h,
        }
    }

    /// Combined design-to-physical scale factor (uniform on isotropic buffers).
    #[inline]
    pub fn design_to_px_scale(&self) -> f32 {
        self.logical_fit * ((self.px_scale_x + self.px_scale_y) * 0.5)
    }

    /// Affine `tiny_skia::Transform` mapping canonical design coordinates directly to physical pixels.
    #[inline]
    pub fn skia_transform(&self) -> Transform {
        let sx = self.logical_fit * self.px_scale_x;
        let sy = self.logical_fit * self.px_scale_y;
        let tx = self.logical_offset_x * self.px_scale_x;
        let ty = self.logical_offset_y * self.px_scale_y;
        Transform::from_row(sx, 0.0, 0.0, sy, tx, ty)
    }

    /// Map canonical design point `(dx, dy)` to physical pixel coordinates `(px, py)`.
    #[inline]
    pub fn design_to_physical(&self, dx: f32, dy: f32) -> (f32, f32) {
        let lx = dx * self.logical_fit + self.logical_offset_x;
        let ly = dy * self.logical_fit + self.logical_offset_y;
        (lx * self.px_scale_x, ly * self.px_scale_y)
    }

    /// Map Wayland logical coordinate `(lx, ly)` into canonical `315 x 330` design space.
    #[inline]
    pub fn logical_to_design(&self, lx: f32, ly: f32) -> (f32, f32) {
        (
            (lx - self.logical_offset_x) / self.logical_fit,
            (ly - self.logical_offset_y) / self.logical_fit,
        )
    }

    /// Map a `DesignRect` to an integer `LogicalRect`.
    pub fn design_rect_to_logical(&self, r: DesignRect) -> LogicalRect {
        let x0 = (r.x * self.logical_fit + self.logical_offset_x).floor() as i32;
        let y0 = (r.y * self.logical_fit + self.logical_offset_y).floor() as i32;
        let x1 = ((r.x + r.w) * self.logical_fit + self.logical_offset_x).ceil() as i32;
        let y1 = ((r.y + r.h) * self.logical_fit + self.logical_offset_y).ceil() as i32;
        LogicalRect::new(x0, y0, (x1 - x0).max(1), (y1 - y0).max(1))
    }

    /// Map a `DesignRect` to a `PhysicalClipRect` clamped to surface bounds.
    pub fn design_rect_to_physical_clip(&self, r: DesignRect) -> PhysicalClipRect {
        let (px, py) = self.design_to_physical(r.x, r.y);
        let pw = r.w * self.logical_fit * self.px_scale_x;
        let ph = r.h * self.logical_fit * self.px_scale_y;
        PhysicalClipRect::from_xywh(px, py, pw, ph, self.surf_w, self.surf_h)
    }
}

/// Compute the logical bounding box of the `Guest Typing Feedback` pill badge for `(logical_w, logical_h)`.
pub(crate) fn guest_typing_badge_logical_rect(logical_w: f32, logical_h: f32) -> LogicalRect {
    let vp = ViewportTransform::new(
        logical_w,
        logical_h,
        logical_w.round().max(1.0) as u32,
        logical_h.round().max(1.0) as u32,
    );
    vp.design_rect_to_logical(TYPING_BADGE_DESIGN_RECT)
}

#[inline]
fn lerp_pt2(a: (f32, f32), b: (f32, f32), t: f32) -> (f32, f32) {
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
}

/// Tilted perspective trapezoid quad (narrower top/far edge -> wider bottom/near edge)
/// shared by the 65% mechanical keyboard and Magic Trackpad / mouse mat.
#[derive(Debug, Clone, Copy, PartialEq)]
struct PerspectiveQuad {
    /// Outer case corners `[top_left, top_right, bottom_right, bottom_left]`.
    outer: [(f32, f32); 4],
    /// Inner key-matrix / active-touch quad `[top_left, top_right, bottom_right, bottom_left]`.
    inner: [(f32, f32); 4],
    /// Front 3D chassis bevel depth in design units.
    lip_depth: f32,
    /// Tilt angle in radians.
    tilt_rad: f32,
}

impl PerspectiveQuad {
    #[allow(clippy::too_many_arguments)]
    fn new_trapezoid(
        cx: f32,
        cy: f32,
        top_hw: f32,
        bot_hw: f32,
        half_h: f32,
        tilt_deg: f32,
        inset_x_top: f32,
        inset_x_bot: f32,
        inset_top: f32,
        inset_bot: f32,
        lip_depth: f32,
    ) -> Self {
        let tilt_rad = tilt_deg.to_radians();
        let (s, c) = tilt_rad.sin_cos();
        let rot = |lx: f32, ly: f32| -> (f32, f32) { (cx + lx * c - ly * s, cy + lx * s + ly * c) };

        let outer = [
            rot(-top_hw, -half_h),
            rot(top_hw, -half_h),
            rot(bot_hw, half_h),
            rot(-bot_hw, half_h),
        ];
        let inner = [
            rot(-(top_hw - inset_x_top), -half_h + inset_top),
            rot(top_hw - inset_x_top, -half_h + inset_top),
            rot(bot_hw - inset_x_bot, half_h - inset_bot),
            rot(-(bot_hw - inset_x_bot), half_h - inset_bot),
        ];
        Self {
            outer,
            inner,
            lip_depth,
            tilt_rad,
        }
    }

    /// Canonical `~3.4°` tilted cat-desk 65% mechanical keyboard trapezoid (`cx` centered).
    fn keyboard_65(cx: f32) -> Self {
        Self::new_trapezoid(cx, 253.0, 77.0, 85.0, 23.8, -3.4, 4.8, 5.6, 4.0, 4.6, 3.0)
    }

    /// Canonical angled Magic Trackpad / mouse mat trapezoid on viewer-left.
    fn peripheral_pad() -> Self {
        Self::new_trapezoid(49.5, 251.5, 23.2, 26.8, 21.8, 3.6, 3.2, 3.6, 3.2, 3.6, 2.2)
    }

    /// Perspective-foreshortened depth parameter (`v = 0` far/top .. `1` near/bottom).
    #[inline]
    fn warp_v(v: f32) -> f32 {
        let vc = v.clamp(0.0, 1.0);
        vc * (0.88 + 0.12 * vc)
    }

    /// Evaluate a normalized point `(u, v)` in `[0, 1] x [0, 1]` inside the inner matrix quad
    /// with perspective foreshortening.
    #[inline]
    fn eval_inner_uv(&self, u: f32, v: f32) -> (f32, f32) {
        let uc = u.clamp(0.0, 1.0);
        let vp = Self::warp_v(v);
        let left = lerp_pt2(self.inner[0], self.inner[3], vp);
        let right = lerp_pt2(self.inner[1], self.inner[2], vp);
        lerp_pt2(left, right, uc)
    }

    /// Evaluate a normalized point `(u, v)` in `[0, 1] x [0, 1]` across the outer chassis quad.
    #[inline]
    fn eval_outer_uv(&self, u: f32, v: f32) -> (f32, f32) {
        let uc = u.clamp(0.0, 1.0);
        let vc = v.clamp(0.0, 1.0);
        let left = lerp_pt2(self.outer[0], self.outer[3], vc);
        let right = lerp_pt2(self.outer[1], self.outer[2], vc);
        lerp_pt2(left, right, uc)
    }

    /// Point-in-convex-quad hit-test (including the 3D front chassis lip).
    fn contains_point(&self, px: f32, py: f32) -> bool {
        let p = (px, py);
        let b2 = (self.outer[2].0, self.outer[2].1 + self.lip_depth);
        let b3 = (self.outer[3].0, self.outer[3].1 + self.lip_depth);
        point_in_triangle(p, [self.outer[0], self.outer[1], b2])
            || point_in_triangle(p, [self.outer[0], b2, b3])
            || dist_sq_to_segment(p, self.outer[0], self.outer[1]) <= 2.4 * 2.4
            || dist_sq_to_segment(p, self.outer[1], b2) <= 2.4 * 2.4
            || dist_sq_to_segment(p, b2, b3) <= 2.4 * 2.4
            || dist_sq_to_segment(p, b3, self.outer[0]) <= 2.4 * 2.4
    }

    /// Emit exact triangles + rounded edge capsules for CPU Analytic Hit-Mask generation.
    fn emit_analytic(&self, emit: &mut impl FnMut(AnalyticPrimitive)) {
        let p0 = self.outer[0];
        let p1 = self.outer[1];
        let p2 = (self.outer[2].0, self.outer[2].1 + self.lip_depth);
        let p3 = (self.outer[3].0, self.outer[3].1 + self.lip_depth);
        emit(AnalyticPrimitive::Triangle { pts: [p0, p1, p2] });
        emit(AnalyticPrimitive::Triangle { pts: [p0, p2, p3] });
        for &(a, b) in &[(p0, p1), (p1, p2), (p2, p3), (p3, p0)] {
            emit(AnalyticPrimitive::Capsule { a, b, radius: 1.8 });
        }
    }
}

/// Geometry of the collar-hung fish-shaped pendulum name tag (`catNameTags`).
#[derive(Debug, Clone, Copy)]
struct CollarFishTagGeom {
    /// Neck pivot where the tiny bell & jump-ring attach.
    pivot: (f32, f32),
    /// Swung pendulum center of the horizontal fish charm.
    center: (f32, f32),
    /// Damped pendulum swing angle (radians).
    swing_angle: f32,
    /// Half-width of the fish charm (from fish nose to tail-fin tips).
    half_w: f32,
    /// Half-height of the fish charm body.
    half_h: f32,
}

impl CollarFishTagGeom {
    fn from_neck(nl: (f32, f32), nr: (f32, f32), pose: &CatPose, label: &str) -> Self {
        let mid_x = (nl.0 + nr.0) * 0.5;
        let mid_y = (nl.1 + nr.1) * 0.5 + 3.6;
        let bell_sway = (pose.scruff_swing * 1.8 + pose.typing_sway * 1.1).clamp(-3.5, 3.5);
        let pivot = (mid_x + bell_sway, mid_y + 3.6);

        let char_units: f32 = label
            .chars()
            .map(|c| if c.is_ascii() { 5.0 } else { 8.6 })
            .sum();
        let total_w = (char_units + 24.0).clamp(44.0, 82.0);
        let half_w = total_w * 0.5;
        let half_h = 8.4;

        let swing_angle = pose.tag_swing_angle.clamp(-0.48, 0.48);
        let pendulum_len = 17.6;
        let (sin_a, cos_a) = swing_angle.sin_cos();
        let center = (
            pivot.0 + pendulum_len * sin_a,
            pivot.1 + pendulum_len * cos_a,
        );

        Self {
            pivot,
            center,
            swing_angle,
            half_w,
            half_h,
        }
    }

    fn hit_contains(&self, px: f32, py: f32) -> bool {
        let tilt = -self.swing_angle * 0.65;
        point_in_rotated_ellipse(
            (px, py),
            self.center,
            self.half_w + 3.0,
            self.half_h + 2.8,
            tilt,
        )
    }

    fn emit_analytic(&self, emit: &mut impl FnMut(AnalyticPrimitive)) {
        emit(AnalyticPrimitive::Ellipse {
            cx: self.pivot.0,
            cy: self.pivot.1 + 1.2,
            rx: 4.8,
            ry: 4.8,
        });
        emit(AnalyticPrimitive::Ellipse {
            cx: self.center.0,
            cy: self.center.1,
            rx: self.half_w + 1.8,
            ry: self.half_h + 1.8,
        });
    }
}

#[derive(Debug, Clone, Copy)]
struct EarGeom {
    side_sign: f32,
    /// Outer temple attachment right on `mochi_path` (`mid_l01` / `mid_r01`).
    base_outer: (f32, f32),
    /// Deeper outer root tucked inside the head silhouette for gap-free ear fill.
    root_outer: (f32, f32),
    /// Rounded ear apex center (~18-19% of cat height).
    tip: (f32, f32),
    /// Cubic-Bezier outer control points approaching the rounded apex.
    outer_c1: (f32, f32),
    outer_c2: (f32, f32),
    /// Cubic-Bezier inner control points descending from the rounded apex.
    inner_c1: (f32, f32),
    inner_c2: (f32, f32),
    /// Inner crown attachment right on `mochi_path` (`crown_left` / `crown_right`).
    base_inner: (f32, f32),
    /// Deeper inner root tucked inside the crown silhouette for gap-free ear fill.
    root_inner: (f32, f32),
    inner_outer: (f32, f32),
    inner_tip: (f32, f32),
    inner_base: (f32, f32),
}

impl EarGeom {
    #[inline]
    fn triangle(&self) -> [(f32, f32); 3] {
        [self.base_outer, self.tip, self.base_inner]
    }
}

/// Unified geometric pose layout shared identically by `draw_scene`, `hit_test_scene`,
/// and `for_each_scene_analytic_primitive`.
#[derive(Debug, Clone)]
struct SceneLayout {
    cat_cx: f32,
    width_scale: f32,
    pose: CatPose,
    palette: BreedPalette,
    collar_color: CollarColor,
    head_center: (f32, f32),
    crown_pt: (f32, f32),
    crown_left: (f32, f32),
    crown_right: (f32, f32),
    base_pt: (f32, f32),
    left_pts: [(f32, f32); 11],
    right_pts: [(f32, f32); 11],
    ears: [EarGeom; 2],
    hind_paws: [(f32, f32); 2],
    left_shoulder: (f32, f32),
    right_shoulder: (f32, f32),
    nose_center: (f32, f32),
    chin_center: (f32, f32),
    head_zone_center: (f32, f32),
    parallax: (f32, f32),
    tail_bezier: [(f32, f32); 4],
    tail_key_target: Option<(f32, f32)>,
    keyboard_quad: Option<PerspectiveQuad>,
    mouse_pad_quad: Option<PerspectiveQuad>,
    keyboard_orientation: KeyboardOrientation,
    collar_fish_tag: Option<CollarFishTagGeom>,
    guest_name_tag_rect: Option<DesignRect>,
}

impl SceneLayout {
    fn from_scene(scene: &RenderScene) -> Self {
        match scene {
            RenderScene::Main(main) => Self::from_main(main),
            RenderScene::Guest(guest) => Self::from_guest(guest),
        }
    }

    fn from_main(main: &MainPetScene) -> Self {
        let pet = &main.pet;
        let palette = pet.palette();
        let pose = pet.pose();
        let cat_cx = 164.0;
        let (keyboard_quad, mouse_pad_quad) = if main.desk_peripherals_hidden {
            (None, None)
        } else {
            (
                Some(PerspectiveQuad::keyboard_65(167.5)),
                Some(PerspectiveQuad::peripheral_pad()),
            )
        };
        let fish_label = main
            .name_tag
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        Self::build(
            cat_cx,
            pose,
            palette,
            main.collar_color,
            keyboard_quad,
            mouse_pad_quad,
            main.keyboard_orientation,
            fish_label,
            None,
        )
    }

    fn from_guest(guest_scene: &GuestPetScene) -> Self {
        let guest = &guest_scene.guest;
        let palette = guest.palette();
        let pose = guest.pose();
        let cat_cx = 157.5;
        let keyboard_quad = if guest.prop == CompanionProp::Keyboard {
            Some(PerspectiveQuad::keyboard_65(159.0))
        } else {
            None
        };
        let guest_name_tag_rect = if guest_scene.inline_chat.is_none() && guest_scene.show_name_tag
        {
            let trimmed = guest.nick.trim();
            if !trimmed.is_empty() {
                Some(default_name_tag_rect(cat_cx, trimmed))
            } else {
                None
            }
        } else {
            None
        };
        let fish_label = guest_scene
            .name_tag
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        Self::build(
            cat_cx,
            pose,
            palette,
            guest.collar_color,
            keyboard_quad,
            None,
            guest_scene.keyboard_orientation,
            fish_label,
            guest_name_tag_rect,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        cat_cx: f32,
        pose: CatPose,
        palette: BreedPalette,
        collar_color: CollarColor,
        keyboard_quad: Option<PerspectiveQuad>,
        mouse_pad_quad: Option<PerspectiveQuad>,
        keyboard_orientation: KeyboardOrientation,
        fish_tag_label: Option<&str>,
        guest_name_tag_rect: Option<DesignRect>,
    ) -> Self {
        let width_scale = match palette.id {
            "gray" => 1.04,
            "ragdoll" => 1.02,
            _ => 1.0,
        };
        let silhouette = pose.silhouette_slices_in(
            cat_cx,
            CANONICAL_CAT_TOP_Y,
            CANONICAL_CAT_HEIGHT,
            width_scale,
        );
        let left_pts = silhouette.left_pts;
        let right_pts = silhouette.right_pts;
        let crown_pt = silhouette.crown_pt;
        let base_pt = silhouette.base_pt;
        let head_center =
            pose.spine_point_in(0.24, cat_cx, CANONICAL_CAT_TOP_Y, CANONICAL_CAT_HEIGHT);

        let (sin_h, cos_h) = pose.head_tilt.sin_cos();
        let l0 = left_pts[0];
        let l1 = left_pts[1];
        let r0 = right_pts[0];
        let r1 = right_pts[1];
        let mid_l01 = ((l0.0 + l1.0) * 0.5, (l0.1 + l1.1) * 0.5);
        let mid_r01 = ((r0.0 + r1.0) * 0.5, (r0.1 + r1.1) * 0.5);
        let crown_inset = 21.5 * width_scale;
        let crown_left = (
            l0.0 + crown_inset * cos_h + 2.6 * sin_h,
            l0.1 + crown_inset * sin_h - 2.6 * cos_h,
        );
        let crown_right = (
            r0.0 - crown_inset * cos_h + 2.6 * sin_h,
            r0.1 - crown_inset * sin_h - 2.6 * cos_h,
        );

        let parallax_x = pose.face_turn_x * 6.4;
        let parallax_y = pose.face_turn_y * 2.8 - pose.chin_lift * 4.2;
        let parallax = (parallax_x, parallax_y);

        let nose_center = pose.rotate_around_head(head_center, parallax_x, 12.4 + parallax_y);
        let chin_center =
            pose.rotate_around_head(head_center, parallax_x * 0.72, 28.2 + parallax_y * 0.6);
        let head_zone_center = pose.rotate_around_head(head_center, 0.0, -10.5);

        let ears = [
            compute_ear_geom(&pose, head_center, mid_l01, crown_left, -1.0, width_scale),
            compute_ear_geom(&pose, head_center, mid_r01, crown_right, 1.0, width_scale),
        ];

        let sc = pose.scruff_amount.clamp(0.0, 1.0);
        let foot_drop = sc * 6.5;
        let foot_sway = sc * pose.scruff_swing * 7.0;
        let hind_paws = [
            (base_pt.0 - 33.4 + foot_sway, base_pt.1 - 4.8 + foot_drop),
            (base_pt.0 + 33.4 + foot_sway, base_pt.1 - 4.8 + foot_drop),
        ];

        let sh_l_contour = (
            left_pts[4].0 + (left_pts[5].0 - left_pts[4].0) * 0.65,
            left_pts[4].1 + (left_pts[5].1 - left_pts[4].1) * 0.65,
        );
        let sh_r_contour = (
            right_pts[4].0 + (right_pts[5].0 - right_pts[4].0) * 0.65,
            right_pts[4].1 + (right_pts[5].1 - right_pts[4].1) * 0.65,
        );
        let left_shoulder = (sh_l_contour.0 + 13.5, sh_l_contour.1);
        let right_shoulder = (sh_r_contour.0 - 13.5, sh_r_contour.1);

        let collar_fish_tag = fish_tag_label
            .map(|label| CollarFishTagGeom::from_neck(left_pts[3], right_pts[3], &pose, label));

        let tail_key_target = keyboard_quad
            .map(|kb| kb.eval_inner_uv(pose.tail_key_target_u, pose.tail_key_target_v));
        let tail_bezier = pose.tail_bezier_with_target_in(
            cat_cx,
            CANONICAL_CAT_TOP_Y,
            CANONICAL_CAT_HEIGHT,
            tail_key_target,
        );

        Self {
            cat_cx,
            width_scale,
            pose,
            palette,
            collar_color,
            head_center,
            crown_pt,
            crown_left,
            crown_right,
            base_pt,
            left_pts,
            right_pts,
            ears,
            hind_paws,
            left_shoulder,
            right_shoulder,
            nose_center,
            chin_center,
            head_zone_center,
            parallax,
            tail_bezier,
            tail_key_target,
            keyboard_quad,
            mouse_pad_quad,
            keyboard_orientation,
            collar_fish_tag,
            guest_name_tag_rect,
        }
    }

    #[inline]
    fn face_pt(&self, lx: f32, ly: f32) -> (f32, f32) {
        self.pose
            .rotate_around_head(self.head_center, lx + self.parallax.0, ly + self.parallax.1)
    }

    #[inline]
    fn head_pt(&self, lx: f32, ly: f32) -> (f32, f32) {
        self.pose.rotate_around_head(self.head_center, lx, ly)
    }

    /// Low desk-edge resting forepaw anchor (`tuckHome` right behind the keyboard top bezel,
    /// or neatly grounded at the front desk edge in peripheral-free `pure` mode).
    #[inline]
    fn tuck_home_paw(&self, side_sign: f32, has_desk: bool) -> (f32, f32) {
        let lower_sp =
            self.pose
                .spine_point_in(0.92, self.cat_cx, CANONICAL_CAT_TOP_Y, CANONICAL_CAT_HEIGHT);
        if let Some(kb) = self.keyboard_quad {
            let u = if side_sign < 0.0 { 0.34 } else { 0.62 };
            let bezel_pt = kb.eval_outer_uv(u, 0.0);
            (
                lower_sp.0 + side_sign * 21.5,
                (bezel_pt.1 - 8.8).clamp(216.5, 219.2),
            )
        } else if has_desk {
            (lower_sp.0 + side_sign * 21.0, self.base_pt.1 - 4.0)
        } else {
            (lower_sp.0 + side_sign * 19.5, self.base_pt.1 - 10.5)
        }
    }

    /// Adaptively apply loaf tuck or scruff dangle to a desk/prop forepaw target.
    fn adjust_paw_for_pose(&self, raw_target: (f32, f32), side_sign: f32) -> (f32, f32) {
        let mut target = raw_target;

        // Deep-sleep loaf tucks forepaws cozily under the lower pear body
        let sl = self.pose.sleep_amount.clamp(0.0, 1.0);
        if sl > 0.01 {
            let loaf_pt = (self.base_pt.0 + side_sign * 17.5, self.base_pt.1 - 8.5);
            target = (
                target.0 + (loaf_pt.0 - target.0) * sl,
                target.1 + (loaf_pt.1 - target.1) * sl,
            );
        }

        // Scruff-drag dangles forepaws limply beneath the chest with pendulum inertia
        let dg = self.pose.paws_dangling.clamp(0.0, 1.0);
        if dg > 0.01 {
            let chest = self.pose.spine_point_in(
                0.76,
                self.cat_cx,
                CANONICAL_CAT_TOP_Y,
                CANONICAL_CAT_HEIGHT,
            );
            let sw = self.pose.scruff_swing.clamp(-1.8, 1.8);
            let dangle_pt = (
                chest.0 + side_sign * 18.5 + sw * 8.5,
                chest.1 + 22.0 - side_sign * sw * 1.8,
            );
            target = (
                target.0 + (dangle_pt.0 - target.0) * dg,
                target.1 + (dangle_pt.1 - target.1) * dg,
            );
        }

        target
    }
}

fn compute_ear_geom(
    pose: &CatPose,
    head_center: (f32, f32),
    base_outer: (f32, f32),
    base_inner: (f32, f32),
    side_sign: f32,
    width_scale: f32,
) -> EarGeom {
    // 2.5D head-turn parallax shifts ear apex subtly opposite to facial front
    let ear_px = -pose.face_turn_x * 2.1;
    let asym = (1.0 - side_sign * pose.face_turn_x * 0.05) * width_scale;

    let perk = pose.ear_perk;
    let airplane_drop = (-perk).max(0.0) * 6.4;
    let airplane_spread = (-perk).max(0.0) * 4.2;
    let perk_lift = perk.max(0.0) * 3.4;

    let twitch = if side_sign < 0.0 {
        pose.ear_twitch_left
    } else {
        pose.ear_twitch_right
    };
    let twitch_ang = side_sign * (twitch * PI).sin() * 0.20;

    // Un-rotate base_outer & base_inner into head-local space so cubic rounded apex & twitch stay coherent
    let to_local = |p: (f32, f32)| -> (f32, f32) {
        let (s, c) = (-pose.head_tilt).sin_cos();
        let dx = p.0 - head_center.0;
        let dy = p.1 - head_center.1;
        (dx * c - dy * s, dx * s + dy * c)
    };
    let bo_local = to_local(base_outer);
    let bi_local = to_local(base_inner);
    let pivot = (
        (bo_local.0 + bi_local.0) * 0.5,
        (bo_local.1 + bi_local.1) * 0.5,
    );

    let rot_twitch = |pt: (f32, f32)| -> (f32, f32) {
        let (s, c) = twitch_ang.sin_cos();
        let rx = pt.0 - pivot.0;
        let ry = pt.1 - pivot.1;
        (pivot.0 + rx * c - ry * s, pivot.1 + rx * s + ry * c)
    };

    // Shorter, rounder plush ear (~18.3% of CANONICAL_CAT_HEIGHT = ~29.5px from temple base to rounded apex)
    let tip_raw = (
        side_sign * (31.8 * asym + airplane_spread) + ear_px,
        -40.8 - perk_lift + airplane_drop,
    );
    let tip_local = rot_twitch(tip_raw);

    // Tangent across the rounded apex perpendicular to the ear bisector for a smooth plush dome tip
    let axis_x = tip_local.0 - pivot.0;
    let axis_y = tip_local.1 - pivot.1;
    let axis_len = axis_x.hypot(axis_y).max(1.0);
    // Tangent pointing from outer side across apex toward inner side
    let tang_x = -side_sign * (axis_y / axis_len).abs();
    let tang_y = -side_sign * (axis_x / axis_len) * side_sign.signum();
    // Normalize tangent pointing inward (from outer ear edge toward inner crown edge)
    let raw_tx = bi_local.0 - bo_local.0;
    let raw_ty = bi_local.1 - bo_local.1;
    let t_len = raw_tx.hypot(raw_ty).max(1.0);
    let _ = (tang_x, tang_y);
    let ux = raw_tx / t_len;
    let uy = raw_ty / t_len;
    let apex_round = 6.2 * width_scale;

    let oc1_local = (
        bo_local.0 + (tip_local.0 - bo_local.0) * 0.42 + side_sign * 3.2,
        bo_local.1 + (tip_local.1 - bo_local.1) * 0.48 - 1.5,
    );
    let oc2_local = (tip_local.0 - ux * apex_round, tip_local.1 - uy * apex_round);
    let ic1_local = (tip_local.0 + ux * apex_round, tip_local.1 + uy * apex_round);
    let ic2_local = (
        bi_local.0 + (tip_local.0 - bi_local.0) * 0.42 - side_sign * 1.2,
        bi_local.1 + (tip_local.1 - bi_local.1) * 0.48 - 1.0,
    );

    let root_outer_local = (bo_local.0 - side_sign * 4.5, bo_local.1 + 5.5);
    let root_inner_local = (bi_local.0 - side_sign * 2.5, bi_local.1 + 5.5);

    // Compact soft inner pinna tucked inward so outer ear fur rim stays wide & plush
    let io_local = (side_sign * 28.4 * asym + ear_px, -14.6);
    let ib_local = (side_sign * 18.8 * asym + ear_px, -20.2);
    let it_local = rot_twitch((
        side_sign * (25.4 * asym + airplane_spread * 0.78) + ear_px,
        -29.6 - perk_lift * 0.78 + airplane_drop * 0.78,
    ));

    EarGeom {
        side_sign,
        base_outer,
        root_outer: pose.rotate_around_head(head_center, root_outer_local.0, root_outer_local.1),
        tip: pose.rotate_around_head(head_center, tip_local.0, tip_local.1),
        outer_c1: pose.rotate_around_head(head_center, oc1_local.0, oc1_local.1),
        outer_c2: pose.rotate_around_head(head_center, oc2_local.0, oc2_local.1),
        inner_c1: pose.rotate_around_head(head_center, ic1_local.0, ic1_local.1),
        inner_c2: pose.rotate_around_head(head_center, ic2_local.0, ic2_local.1),
        base_inner,
        root_inner: pose.rotate_around_head(head_center, root_inner_local.0, root_inner_local.1),
        inner_outer: pose.rotate_around_head(head_center, io_local.0, io_local.1),
        inner_tip: pose.rotate_around_head(head_center, it_local.0, it_local.1),
        inner_base: pose.rotate_around_head(head_center, ib_local.0, ib_local.1),
    }
}

fn default_name_tag_rect(center_x: f32, label: &str) -> DesignRect {
    let char_units: f32 = label
        .chars()
        .map(|c| if c.is_ascii() { 6.2 } else { 11.0 })
        .sum();
    let w = (char_units + 30.0).clamp(64.0, 176.0);
    DesignRect::new(center_x - w * 0.5, 283.0, w, 20.0)
}

/// Hit-test a logical coordinate `(logical_x, logical_y)` within `(logical_w, logical_h)`
/// against a borrowed [`MainPetScene`] with zero scene cloning.
pub(crate) fn hit_test_main(
    main: &MainPetScene,
    logical_x: f32,
    logical_y: f32,
    logical_w: f32,
    logical_h: f32,
) -> HitZone {
    hit_test_layout(
        logical_x,
        logical_y,
        logical_w,
        logical_h,
        &main.wardrobe,
        || SceneLayout::from_main(main),
        |layout, dx, dy| point_in_main_forelimbs(main, layout, dx, dy),
    )
}

/// Hit-test a logical coordinate `(logical_x, logical_y)` within `(logical_w, logical_h)`
/// against a borrowed [`GuestPetScene`] with zero scene cloning.
pub(crate) fn hit_test_guest(
    guest: &GuestPetScene,
    logical_x: f32,
    logical_y: f32,
    logical_w: f32,
    logical_h: f32,
) -> HitZone {
    hit_test_layout(
        logical_x,
        logical_y,
        logical_w,
        logical_h,
        &guest.wardrobe,
        || SceneLayout::from_guest(guest),
        |layout, dx, dy| point_in_guest_forelimbs(guest, layout, dx, dy),
    )
}

/// Hit-test a logical coordinate `(logical_x, logical_y)` within `(logical_w, logical_h)`
/// against all 5 live deformed cat zones (`Nose`, `Chin`, `Tail`, `Head`, `Body`) + `Keyboard` + `NameTag`.
pub(crate) fn hit_test_scene(
    scene: &RenderScene,
    logical_x: f32,
    logical_y: f32,
    logical_w: f32,
    logical_h: f32,
) -> HitZone {
    match scene {
        RenderScene::Main(main) => hit_test_main(main, logical_x, logical_y, logical_w, logical_h),
        RenderScene::Guest(guest) => {
            hit_test_guest(guest, logical_x, logical_y, logical_w, logical_h)
        }
    }
}

fn hit_test_layout(
    logical_x: f32,
    logical_y: f32,
    logical_w: f32,
    logical_h: f32,
    wardrobe: &WardrobeState,
    build_layout: impl FnOnce() -> SceneLayout,
    in_forelimbs: impl FnOnce(&SceneLayout, f32, f32) -> bool,
) -> HitZone {
    if !logical_x.is_finite()
        || !logical_y.is_finite()
        || !logical_w.is_finite()
        || !logical_h.is_finite()
        || logical_w <= 0.0
        || logical_h <= 0.0
        || logical_x < 0.0
        || logical_y < 0.0
        || logical_x >= logical_w
        || logical_y >= logical_h
    {
        return HitZone::None;
    }

    let vp = ViewportTransform::new(
        logical_w,
        logical_h,
        logical_w.round().max(1.0) as u32,
        logical_h.round().max(1.0) as u32,
    );
    let (dx, dy) = vp.logical_to_design(logical_x, logical_y);
    let layout = build_layout();

    // 1. Nose boop zone (rotated with head_tilt)
    if point_in_rotated_ellipse(
        (dx, dy),
        layout.nose_center,
        15.2,
        11.2,
        layout.pose.head_tilt,
    ) {
        return HitZone::Nose;
    }

    // 2. Chin scratch zone below mouth (rotated with head_tilt)
    if point_in_rotated_ellipse(
        (dx, dy),
        layout.chin_center,
        22.8,
        9.2,
        layout.pose.head_tilt,
    ) {
        return HitZone::Chin;
    }

    // 3. Collar-hung fish pendulum name tag (Main) or friend nickname badge (Guest)
    if let Some(fish) = layout.collar_fish_tag {
        if fish.hit_contains(dx, dy) {
            return HitZone::NameTag;
        }
    }
    if let Some(tag_rect) = layout.guest_name_tag_rect {
        if tag_rect.contains(dx, dy) {
            return HitZone::NameTag;
        }
    }

    // 4. Perspective trapezoid 65% keyboard & Magic Trackpad / mouse mat
    if let Some(kb) = layout.keyboard_quad {
        if kb.contains_point(dx, dy) {
            return HitZone::Keyboard;
        }
    }
    if let Some(mp) = layout.mouse_pad_quad {
        if mp.contains_point(dx, dy) {
            return HitZone::Keyboard;
        }
    }

    // 5. Visible outer tail shaft & tip (including dual-mode tail-key arc)
    let hip_right_x = layout.right_pts[7].0 - 12.0;
    if (dx > hip_right_x || layout.pose.tail_key_reach > 0.15)
        && distance_to_cubic_bezier(dx, dy, layout.tail_bezier) <= 12.5
    {
        return HitZone::Tail;
    }

    // 6. Head & rounded ears zone (forehead, cheeks above jaw, rounded ears, and equipped hats/headset)
    if point_in_cat_head(&layout, dx, dy) || point_in_head_wardrobe_2d(&layout, wardrobe, dx, dy) {
        return HitZone::Head;
    }

    // 7. Continuous pear-shaped mochi torso, forelimbs, hind paws & neckwear
    if point_in_cat_torso(&layout, dx, dy)
        || in_forelimbs(&layout, dx, dy)
        || point_in_neck_wardrobe_2d(&layout, wardrobe, dx, dy)
    {
        return HitZone::Body;
    }

    // Fallback inner tail check
    if distance_to_cubic_bezier(dx, dy, layout.tail_bezier) <= 12.5 {
        return HitZone::Tail;
    }

    HitZone::None
}

fn point_in_rotated_ellipse(
    p: (f32, f32),
    center: (f32, f32),
    rx: f32,
    ry: f32,
    angle_rad: f32,
) -> bool {
    if rx <= 0.0 || ry <= 0.0 {
        return false;
    }
    let (s, c) = (-angle_rad).sin_cos();
    let ox = p.0 - center.0;
    let oy = p.1 - center.1;
    let lx = (ox * c - oy * s) / rx;
    let ly = (ox * s + oy * c) / ry;
    lx * lx + ly * ly <= 1.0
}

fn point_in_cat_head(layout: &SceneLayout, dx: f32, dy: f32) -> bool {
    let p = (dx, dy);
    for ear in &layout.ears {
        if point_in_triangle(p, ear.triangle())
            || dist_sq_to_segment(p, ear.base_outer, ear.tip) <= 4.8 * 4.8
            || dist_sq_to_segment(p, ear.tip, ear.base_inner) <= 4.5 * 4.5
        {
            return true;
        }
    }
    if point_in_rotated_ellipse(
        p,
        layout.head_zone_center,
        43.5 * layout.width_scale,
        23.5,
        layout.pose.head_tilt,
    ) {
        return true;
    }
    point_in_rotated_ellipse(
        p,
        layout.head_center,
        46.5 * layout.width_scale,
        28.8,
        layout.pose.head_tilt,
    )
}

fn point_in_cat_torso(layout: &SceneLayout, dx: f32, dy: f32) -> bool {
    for &(fx, fy) in &layout.hind_paws {
        let ux = (dx - fx) / 15.2;
        let uy = (dy - fy) / 10.6;
        if ux * ux + uy * uy <= 1.0 {
            return true;
        }
    }

    // Check against the live deformed BODY_SLICES horizontal bands (from neck down to base)
    for i in 0..10 {
        let l0 = layout.left_pts[i];
        let l1 = layout.left_pts[i + 1];
        let r0 = layout.right_pts[i];
        let r1 = layout.right_pts[i + 1];
        let min_y = l0.1.min(r0.1) - 2.0;
        let max_y = l1.1.max(r1.1) + 2.0;
        if dy >= min_y && dy <= max_y {
            let span = (max_y - min_y).max(1.0);
            let u = ((dy - min_y) / span).clamp(0.0, 1.0);
            let lx = l0.0 + (l1.0 - l0.0) * u - 1.5;
            let rx = r0.0 + (r1.0 - r0.0) * u + 1.5;
            if dx >= lx && dx <= rx {
                return true;
            }
        }
    }
    false
}

fn point_in_main_forelimbs(main: &MainPetScene, layout: &SceneLayout, dx: f32, dy: f32) -> bool {
    let (left_paw, right_paw) =
        if let (Some(kb_quad), Some(mp_quad)) = (layout.keyboard_quad, layout.mouse_pad_quad) {
            let ptr = compute_pointer_anchor(
                mp_quad,
                main.trackpad_enabled,
                layout.keyboard_orientation,
                main.pet.cursor_position,
            );
            let (l_paw, r_paw) = compute_main_forepaw_targets(layout, kb_quad, ptr, &main.pet);
            (l_paw.paw_pos, r_paw.paw_pos)
        } else {
            let (l_paw, r_paw) = compute_pure_main_forepaws(layout);
            (l_paw.paw_pos, r_paw.paw_pos)
        };

    dist_sq_to_segment((dx, dy), layout.left_shoulder, left_paw) <= 11.2 * 11.2
        || dist_sq_to_segment((dx, dy), layout.right_shoulder, right_paw) <= 11.2 * 11.2
}

fn compute_guest_forepaws(
    layout: &SceneLayout,
    guest: &GuestPetState,
) -> ((f32, f32), f32, (f32, f32), f32) {
    let cx = layout.cat_cx;
    match guest.prop {
        CompanionProp::Pure => {
            let tucked_l = layout.tuck_home_paw(-1.0, false);
            let tucked_r = layout.tuck_home_paw(1.0, false);
            let pure_alpha = guest.pure_tap_alpha();
            let reach = (pure_alpha * PI * 0.5).sin();
            let (raw_l, l_pulse, raw_r, r_pulse) = if pure_alpha > 0.0 {
                match guest.pure_paw_side {
                    PawSide::Left => (
                        (tucked_l.0 - 1.5 * reach, tucked_l.1 + 8.0 * reach),
                        pure_alpha,
                        tucked_r,
                        0.0,
                    ),
                    PawSide::Right => (
                        tucked_l,
                        0.0,
                        (tucked_r.0 + 1.5 * reach, tucked_r.1 + 8.0 * reach),
                        pure_alpha,
                    ),
                }
            } else {
                (tucked_l, 0.0, tucked_r, 0.0)
            };
            (
                layout.adjust_paw_for_pose(raw_l, -1.0),
                l_pulse,
                layout.adjust_paw_for_pose(raw_r, 1.0),
                r_pulse,
            )
        }
        CompanionProp::Keyboard => {
            let kb_quad = layout
                .keyboard_quad
                .unwrap_or_else(|| PerspectiveQuad::keyboard_65(159.0));
            let badge_alpha = if guest.show_guest_typing {
                guest.typing_badge_alpha()
            } else {
                0.0
            };
            let reach = badge_alpha * badge_alpha * (3.0 - 2.0 * badge_alpha);
            let bob = if badge_alpha > 0.0 {
                (guest.typing_badge_timer_secs * 18.0).sin() * 2.2
            } else {
                0.0
            };
            let tucked_l = layout.tuck_home_paw(-1.0, true);
            let tucked_r = layout.tuck_home_paw(1.0, true);
            let base_l = kb_quad.eval_inner_uv(0.36, 0.42);
            let base_r = kb_quad.eval_inner_uv(0.66, 0.42);
            let active_l = (base_l.0, base_l.1 + bob.max(0.0));
            let active_r = (base_r.0, base_r.1 + (-bob).max(0.0));
            let raw_l = (
                tucked_l.0 + (active_l.0 - tucked_l.0) * reach,
                tucked_l.1 + (active_l.1 - tucked_l.1) * reach,
            );
            let raw_r = (
                tucked_r.0 + (active_r.0 - tucked_r.0) * reach,
                tucked_r.1 + (active_r.1 - tucked_r.1) * reach,
            );
            (
                layout.adjust_paw_for_pose(raw_l, -1.0),
                0.0,
                layout.adjust_paw_for_pose(raw_r, 1.0),
                0.0,
            )
        }
        CompanionProp::Book => (
            layout.adjust_paw_for_pose((cx - 23.0, 224.0), -1.0),
            0.0,
            layout.adjust_paw_for_pose((cx + 23.0, 224.0), 1.0),
            0.0,
        ),
        CompanionProp::Cafe => (
            layout.adjust_paw_for_pose((cx - 21.0, 220.0), -1.0),
            0.0,
            layout.adjust_paw_for_pose((cx + 12.0, 220.0), 1.0),
            0.0,
        ),
        CompanionProp::Cushion | CompanionProp::Scratcher => (
            layout.adjust_paw_for_pose((cx - 18.5, 217.0), -1.0),
            0.0,
            layout.adjust_paw_for_pose((cx + 18.5, 217.0), 1.0),
            0.0,
        ),
    }
}

fn point_in_guest_forelimbs(
    guest_scene: &GuestPetScene,
    layout: &SceneLayout,
    dx: f32,
    dy: f32,
) -> bool {
    let (left_paw, _, right_paw, _) = compute_guest_forepaws(layout, &guest_scene.guest);

    dist_sq_to_segment((dx, dy), layout.left_shoulder, left_paw) <= 11.5 * 11.5
        || dist_sq_to_segment((dx, dy), layout.right_shoulder, right_paw) <= 11.5 * 11.5
}

fn point_in_triangle(p: (f32, f32), tri: [(f32, f32); 3]) -> bool {
    let sign = |p1: (f32, f32), p2: (f32, f32), p3: (f32, f32)| -> f32 {
        (p1.0 - p3.0) * (p2.1 - p3.1) - (p2.0 - p3.0) * (p1.1 - p3.1)
    };
    let d1 = sign(p, tri[0], tri[1]);
    let d2 = sign(p, tri[1], tri[2]);
    let d3 = sign(p, tri[2], tri[0]);
    let has_neg = (d1 < 0.0) || (d2 < 0.0) || (d3 < 0.0);
    let has_pos = (d1 > 0.0) || (d2 > 0.0) || (d3 > 0.0);
    !(has_neg && has_pos)
}

fn eval_cubic(pts: [(f32, f32); 4], t: f32) -> (f32, f32) {
    let u = 1.0 - t;
    let u2 = u * u;
    let u3 = u2 * u;
    let t2 = t * t;
    let t3 = t2 * t;
    let x = u3 * pts[0].0 + 3.0 * u2 * t * pts[1].0 + 3.0 * u * t2 * pts[2].0 + t3 * pts[3].0;
    let y = u3 * pts[0].1 + 3.0 * u2 * t * pts[1].1 + 3.0 * u * t2 * pts[2].1 + t3 * pts[3].1;
    (x, y)
}

fn distance_to_cubic_bezier(px: f32, py: f32, pts: [(f32, f32); 4]) -> f32 {
    const SAMPLES: usize = 24;
    let mut best_sq = f32::INFINITY;
    let mut prev = pts[0];
    for i in 1..=SAMPLES {
        let t = (i as f32) / (SAMPLES as f32);
        let cur = eval_cubic(pts, t);
        let d_sq = dist_sq_to_segment((px, py), prev, cur);
        if d_sq < best_sq {
            best_sq = d_sq;
        }
        prev = cur;
    }
    best_sq.sqrt()
}

pub(crate) fn dist_sq_to_segment(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let vx = b.0 - a.0;
    let vy = b.1 - a.1;
    let wx = p.0 - a.0;
    let wy = p.1 - a.1;
    let len_sq = vx * vx + vy * vy;
    if len_sq <= 1e-6 {
        return wx * wx + wy * wy;
    }
    let t = ((wx * vx + wy * vy) / len_sq).clamp(0.0, 1.0);
    let dx = p.0 - (a.0 + t * vx);
    let dy = p.1 - (a.1 + t * vy);
    dx * dx + dy * dy
}

pub(crate) fn point_in_triangle_2d(p: (f32, f32), tri: [(f32, f32); 3]) -> bool {
    point_in_triangle(p, tri)
}

#[inline]
fn whisker_segments(layout: &SceneLayout, sign: f32) -> [((f32, f32), (f32, f32)); 2] {
    [
        (
            layout.face_pt(sign * 33.8, 11.2),
            layout.face_pt(sign * 49.4, 8.6),
        ),
        (
            layout.face_pt(sign * 33.8, 15.6),
            layout.face_pt(sign * 48.8, 17.8),
        ),
    ]
}

/// Stream every active canonical-design (`315 x 330`) analytic geometry primitive for `scene`
/// directly from the live deformed [`CatPose`] silhouette with zero heap allocations.
pub(crate) fn for_each_scene_analytic_primitive(
    scene: &RenderScene,
    mut emit: impl FnMut(AnalyticPrimitive),
) {
    let layout = SceneLayout::from_scene(scene);
    let pose = &layout.pose;

    // 1. Continuous deformed pear-shaped mochi head+torso slices (crown + 11 overlapping capsules + base)
    emit(AnalyticPrimitive::Ellipse {
        cx: layout.crown_pt.0,
        cy: layout.crown_pt.1 + 2.0,
        rx: 30.5 * layout.width_scale,
        ry: 9.8,
    });
    for (&lp, &rp) in layout.left_pts.iter().zip(&layout.right_pts) {
        let dx = rp.0 - lp.0;
        let dy = rp.1 - lp.1;
        let len = dx.hypot(dy).max(1.0);
        let inset = 7.2_f32.min(len * 0.35);
        let ux = dx / len;
        let uy = dy / len;
        emit(AnalyticPrimitive::Capsule {
            a: (lp.0 + ux * inset, lp.1 + uy * inset),
            b: (rp.0 - ux * inset, rp.1 - uy * inset),
            radius: 10.2,
        });
    }
    emit(AnalyticPrimitive::Ellipse {
        cx: layout.base_pt.0,
        cy: layout.base_pt.1 - 1.8,
        rx: 35.2,
        ry: 8.6,
    });

    // 2. Shorter rounded ears, cheek whiskers, and hind paws
    for ear in &layout.ears {
        emit(AnalyticPrimitive::Triangle {
            pts: ear.triangle(),
        });
        emit(AnalyticPrimitive::Capsule {
            a: ear.base_outer,
            b: ear.tip,
            radius: 5.0,
        });
        emit(AnalyticPrimitive::Capsule {
            a: ear.tip,
            b: ear.base_inner,
            radius: 4.5,
        });
    }
    for &sign in &[-1.0_f32, 1.0] {
        for (wa, wb) in whisker_segments(&layout, sign) {
            emit(AnalyticPrimitive::Capsule {
                a: wa,
                b: wb,
                radius: 1.6,
            });
        }
    }
    for &(fx, fy) in &layout.hind_paws {
        emit(AnalyticPrimitive::Ellipse {
            cx: fx,
            cy: fy,
            rx: 15.2,
            ry: 10.6,
        });
    }

    // Optional slim collar, tiny bell, and swung fish-shaped pendulum name tag
    if let Some(fish) = layout.collar_fish_tag {
        fish.emit_analytic(&mut emit);
    } else if layout.collar_color != CollarColor::None {
        let neck = pose.spine_point_in(
            0.39,
            layout.cat_cx,
            CANONICAL_CAT_TOP_Y,
            CANONICAL_CAT_HEIGHT,
        );
        emit(AnalyticPrimitive::Ellipse {
            cx: neck.0,
            cy: neck.1 + 4.5,
            rx: 5.5,
            ry: 5.5,
        });
    }

    // 3. Multi-mode cubic-Bezier tail (including dual-mode swan-neck / hip-wrap tail-key arc)
    const TAIL_CAPSULES: usize = 8;
    let mut prev_tail = layout.tail_bezier[0];
    for i in 1..=TAIL_CAPSULES {
        let cur_tail = eval_cubic(layout.tail_bezier, (i as f32) / (TAIL_CAPSULES as f32));
        emit(AnalyticPrimitive::Capsule {
            a: prev_tail,
            b: cur_tail,
            radius: 7.6,
        });
        prev_tail = cur_tail;
    }

    if pose.tail_yowl_amount > 0.08 {
        let tip = layout.tail_bezier[3];
        emit(AnalyticPrimitive::Ellipse {
            cx: tip.0 + 9.0,
            cy: tip.1 - 8.0,
            rx: 11.0,
            ry: 12.5,
        });
    }

    // 4. Micro-expression FX overlays (sleepy zZ, dizzy stars, chin hearts, head-pet sparkles)
    if pose.expression == PetExpression::Sleepy || pose.sleep_amount > 0.55 {
        let z_anchor = layout.head_pt(42.5, -26.0);
        emit(AnalyticPrimitive::RoundedRect {
            rect: DesignRect::new(z_anchor.0 - 8.0, z_anchor.1 - 11.0, 22.0, 22.0),
            radius: 3.0,
        });
    }
    if pose.dizzy_amount > 0.08 {
        let halo = layout.head_pt(0.0, -39.0);
        emit(AnalyticPrimitive::Ellipse {
            cx: halo.0,
            cy: halo.1,
            rx: 32.0,
            ry: 10.5,
        });
    }
    if pose.chin_scratch_amount > 0.10 || pose.head_pet_amount > 0.10 {
        for &sign in &[-1.0_f32, 1.0] {
            let hp = layout.head_pt(sign * 43.5, -17.5);
            emit(AnalyticPrimitive::Ellipse {
                cx: hp.0,
                cy: hp.1,
                rx: 9.5,
                ry: 9.5,
            });
        }
    }

    // 5. Scene-specific desk peripherals, companion props, arms/paws, and UI overlays
    match scene {
        RenderScene::Main(main) => {
            let pet = &main.pet;
            let (left_paw, right_paw) = if let (Some(kb_quad), Some(mp_quad)) =
                (layout.keyboard_quad, layout.mouse_pad_quad)
            {
                kb_quad.emit_analytic(&mut emit);
                mp_quad.emit_analytic(&mut emit);

                let pointer_anchor = compute_pointer_anchor(
                    mp_quad,
                    main.trackpad_enabled,
                    layout.keyboard_orientation,
                    pet.cursor_position,
                );
                compute_main_forepaw_targets(&layout, kb_quad, pointer_anchor, pet)
            } else {
                compute_pure_main_forepaws(&layout)
            };

            emit_arm_and_paw_analytic(&mut emit, layout.left_shoulder, left_paw, -1.0);
            emit_arm_and_paw_analytic(&mut emit, layout.right_shoulder, right_paw, 1.0);
            emit_wardrobe_2d_analytic(&mut emit, &layout, &main.wardrobe);

            if main.show_key_bubbles && !pet.key_bubbles.is_empty() {
                emit_floating_key_bubbles_analytic(&mut emit, &pet.key_bubbles);
            }

            if let Some(bubble) = &pet.active_bubble {
                emit_speech_bubble_analytic(
                    &mut emit,
                    bubble,
                    layout.head_center.0,
                    (layout.crown_pt.1 - 12.0).max(56.0),
                );
            }

            if main.inline_chat.is_some() {
                emit_inline_chat_analytic(&mut emit);
            }
        }
        RenderScene::Guest(guest_scene) => {
            let guest = &guest_scene.guest;
            let cx = layout.cat_cx;

            match guest.prop {
                CompanionProp::Pure => {}
                CompanionProp::Cushion => {
                    emit(AnalyticPrimitive::Ellipse {
                        cx,
                        cy: 223.0,
                        rx: 64.0,
                        ry: 19.5,
                    });
                }
                CompanionProp::Scratcher => {
                    emit(AnalyticPrimitive::RoundedRect {
                        rect: DesignRect::new(cx - 65.0, 213.0, 130.0, 28.0),
                        radius: 7.5,
                    });
                }
                CompanionProp::Keyboard => {
                    let kb_quad = layout
                        .keyboard_quad
                        .unwrap_or_else(|| PerspectiveQuad::keyboard_65(159.0));
                    kb_quad.emit_analytic(&mut emit);
                }
                CompanionProp::Book => {
                    emit(AnalyticPrimitive::RoundedRect {
                        rect: DesignRect::new(cx - 49.0, 221.0, 98.0, 38.0),
                        radius: 5.5,
                    });
                }
                CompanionProp::Cafe => {
                    let mug_x = cx + 30.0;
                    let mug_y = 229.0;
                    emit(AnalyticPrimitive::Ellipse {
                        cx: mug_x,
                        cy: mug_y + 11.0,
                        rx: 14.0,
                        ry: 4.5,
                    });
                    emit(AnalyticPrimitive::RoundedRect {
                        rect: DesignRect::new(mug_x - 10.3, mug_y - 6.8, 20.6, 18.6),
                        radius: 4.5,
                    });
                }
            }
            let (l_pt, l_pulse, r_pt, r_pulse) = compute_guest_forepaws(&layout, guest);
            emit_arm_and_paw_analytic(
                &mut emit,
                layout.left_shoulder,
                ForepawTarget::grounded(l_pt, l_pulse),
                -1.0,
            );
            emit_arm_and_paw_analytic(
                &mut emit,
                layout.right_shoulder,
                ForepawTarget::grounded(r_pt, r_pulse),
                1.0,
            );
            emit_wardrobe_2d_analytic(&mut emit, &layout, &guest_scene.wardrobe);

            if guest.show_guest_typing && guest.typing_badge_alpha() > 0.004 {
                emit_inflated_pill(&mut emit, TYPING_BADGE_DESIGN_RECT, 0.8, 12.7);
            }

            if let Some(bubble) = &guest.chat_bubble {
                emit_speech_bubble_analytic(
                    &mut emit,
                    bubble,
                    layout.head_center.0,
                    (layout.crown_pt.1 - 12.0).max(56.0),
                );
            }

            if guest_scene.inline_chat.is_some() {
                emit_inline_chat_analytic(&mut emit);
            } else if let Some(tag_rect) = layout.guest_name_tag_rect {
                emit_inflated_pill(&mut emit, tag_rect, 0.8, 10.0);
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct ForepawTarget {
    paw_pos: (f32, f32),
    shadow_pos: (f32, f32),
    lift_frac: f32,
    contact_impulse: f32,
}

impl ForepawTarget {
    #[inline]
    fn grounded(paw_pos: (f32, f32), contact_impulse: f32) -> Self {
        Self {
            paw_pos,
            shadow_pos: (paw_pos.0, paw_pos.1 + 1.2),
            lift_frac: 0.0,
            contact_impulse,
        }
    }
}

/// Minimum reach floor during an active `PAW_STRIKE_DURATION_SECS` tap impulse so the paw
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

fn compute_pure_main_forepaws(layout: &SceneLayout) -> (ForepawTarget, ForepawTarget) {
    const PURE_PAW_LIFT_PX: f32 = 10.5;
    const PURE_PAW_PRESS_SINK_PX: f32 = 3.8;

    let pose = &layout.pose;
    let left_reach = pose
        .left_paw_reach
        .clamp(0.0, 1.0)
        .max(active_strike_reach(pose.left_paw_strike))
        .max(pose.left_paw_contact.clamp(0.0, 1.0));
    let right_reach = pose
        .right_paw_reach
        .clamp(0.0, 1.0)
        .max(active_strike_reach(pose.right_paw_strike))
        .max(pose.right_paw_contact.clamp(0.0, 1.0));
    let mouse_reach = pose
        .mouse_paw_reach
        .clamp(0.0, 1.0)
        .max(pose.mouse_click_impulse * 0.72);
    let pose_ground_blend = ((1.0 - pose.sleep_amount.clamp(0.0, 1.0))
        * (1.0 - pose.paws_dangling.clamp(0.0, 1.0)))
    .clamp(0.0, 1.0);

    let ext_left = left_reach.max(mouse_reach);
    let kb_weight = if left_reach <= 0.001 {
        0.0
    } else if mouse_reach <= 0.001 {
        1.0
    } else {
        (left_reach / (left_reach + mouse_reach * (1.0 - left_reach))).clamp(0.0, 1.0)
    };
    let tucked_left = layout.tuck_home_paw(-1.0, false);
    let tucked_left_shadow = (tucked_left.0, tucked_left.1 + 1.2);
    let pure_mouse_pt = (
        tucked_left.0 - 4.0,
        tucked_left.1 + 6.0 + pose.mouse_click_impulse * 3.8,
    );
    let pure_mouse_shadow = (pure_mouse_pt.0, pure_mouse_pt.1 + 1.2);
    let pure_left_base = (tucked_left.0 - 1.5, tucked_left.1 + 6.2);
    let pure_left_key_pt = (
        pure_left_base.0,
        pure_left_base.1 - pose.left_paw_lift * PURE_PAW_LIFT_PX
            + pose.left_paw_contact * PURE_PAW_PRESS_SINK_PX,
    );
    let pure_left_key_shadow = (pure_left_base.0, pure_left_base.1 + 1.5);
    let active_left = lerp_pt2(pure_mouse_pt, pure_left_key_pt, kb_weight);
    let active_left_shadow = lerp_pt2(pure_mouse_shadow, pure_left_key_shadow, kb_weight);
    let raw_left = lerp_pt2(tucked_left, active_left, ext_left);
    let raw_left_shadow = lerp_pt2(tucked_left_shadow, active_left_shadow, ext_left);
    let paw_left = layout.adjust_paw_for_pose(raw_left, -1.0);
    let shadow_left = lerp_pt2(
        (paw_left.0, paw_left.1 + 1.2),
        raw_left_shadow,
        pose_ground_blend,
    );
    let left_lift_frac =
        (pose.left_paw_lift.clamp(0.0, 1.0) * kb_weight * ext_left * pose_ground_blend)
            .clamp(0.0, 1.0);
    let left_contact = (pose.left_paw_contact.clamp(0.0, 1.0) * kb_weight)
        .max(pose.mouse_click_impulse.clamp(0.0, 1.0) * (1.0 - kb_weight * 0.5))
        * ext_left
        * pose_ground_blend;

    let tucked_right = layout.tuck_home_paw(1.0, false);
    let tucked_right_shadow = (tucked_right.0, tucked_right.1 + 1.2);
    let pure_right_base = (tucked_right.0 + 1.5, tucked_right.1 + 6.2);
    let pure_right_key_pt = (
        pure_right_base.0,
        pure_right_base.1 - pose.right_paw_lift * PURE_PAW_LIFT_PX
            + pose.right_paw_contact * PURE_PAW_PRESS_SINK_PX,
    );
    let pure_right_key_shadow = (pure_right_base.0, pure_right_base.1 + 1.5);
    let raw_right = lerp_pt2(tucked_right, pure_right_key_pt, right_reach);
    let raw_right_shadow = lerp_pt2(tucked_right_shadow, pure_right_key_shadow, right_reach);
    let paw_right = layout.adjust_paw_for_pose(raw_right, 1.0);
    let shadow_right = lerp_pt2(
        (paw_right.0, paw_right.1 + 1.2),
        raw_right_shadow,
        pose_ground_blend,
    );
    let right_lift_frac =
        (pose.right_paw_lift.clamp(0.0, 1.0) * right_reach * pose_ground_blend).clamp(0.0, 1.0);
    let right_contact = pose.right_paw_contact.clamp(0.0, 1.0) * right_reach * pose_ground_blend;

    (
        ForepawTarget {
            paw_pos: paw_left,
            shadow_pos: shadow_left,
            lift_frac: left_lift_frac,
            contact_impulse: left_contact,
        },
        ForepawTarget {
            paw_pos: paw_right,
            shadow_pos: shadow_right,
            lift_frac: right_lift_frac,
            contact_impulse: right_contact,
        },
    )
}

fn compute_pointer_anchor(
    pad_quad: PerspectiveQuad,
    trackpad_enabled: bool,
    orientation: KeyboardOrientation,
    cursor_pos: [f32; 2],
) -> (f32, f32) {
    let raw_u = cursor_pos[0].clamp(0.0, 1.0);
    let raw_v = cursor_pos[1].clamp(0.0, 1.0);
    // In cat-facing orientation, touch/mouse travel mirrors 180° from the cat's perspective
    let (u, v) = match orientation {
        KeyboardOrientation::Cat => (1.0 - raw_u, 1.0 - raw_v),
        KeyboardOrientation::Viewer => (raw_u, raw_v),
    };
    if trackpad_enabled {
        pad_quad.eval_inner_uv(0.18 + u * 0.64, 0.18 + v * 0.64)
    } else {
        let base = pad_quad.eval_inner_uv(0.26 + u * 0.48, 0.26 + v * 0.48);
        let toe_offset = match orientation {
            KeyboardOrientation::Cat => 1.5,
            KeyboardOrientation::Viewer => -1.5,
        };
        (base.0, base.1 + toe_offset)
    }
}

fn resolve_paw_key_center(
    kb_quad: PerspectiveQuad,
    orientation: KeyboardOrientation,
    key_id: &str,
) -> (f32, f32) {
    let spec = resolve_65_key_spec(key_id);
    let (ku, kv) = screen_oriented_key_uv(spec, orientation, false);
    kb_quad.eval_inner_uv(ku, kv)
}

fn compute_main_forepaw_targets(
    layout: &SceneLayout,
    kb_quad: PerspectiveQuad,
    pointer_anchor: (f32, f32),
    pet: &PetState,
) -> (ForepawTarget, ForepawTarget) {
    const MAX_PAW_LIFT_PX: f32 = 17.5;
    const PAW_PRESS_SINK_PX: f32 = 2.2;

    let pose = &layout.pose;
    let orientation = layout.keyboard_orientation;
    let left_reach = pose
        .left_paw_reach
        .clamp(0.0, 1.0)
        .max(active_strike_reach(pose.left_paw_strike))
        .max(pose.left_paw_contact.clamp(0.0, 1.0));
    let right_reach = pose
        .right_paw_reach
        .clamp(0.0, 1.0)
        .max(active_strike_reach(pose.right_paw_strike))
        .max(pose.right_paw_contact.clamp(0.0, 1.0));
    let mouse_reach = pose
        .mouse_paw_reach
        .clamp(0.0, 1.0)
        .max(pose.mouse_click_impulse * 0.72);
    let pose_ground_blend = ((1.0 - pose.sleep_amount.clamp(0.0, 1.0))
        * (1.0 - pose.paws_dangling.clamp(0.0, 1.0)))
    .clamp(0.0, 1.0);

    let active_left_key = pet.active_key_for_paw(PawSide::Left);
    let left_base_key = active_left_key
        .map(|k| resolve_paw_key_center(kb_quad, orientation, k))
        .unwrap_or_else(|| kb_quad.eval_inner_uv(0.32, 0.45));
    let left_key_pt = (
        left_base_key.0,
        left_base_key.1 - pose.left_paw_lift * MAX_PAW_LIFT_PX
            + pose.left_paw_contact * PAW_PRESS_SINK_PX,
    );
    let left_key_shadow = (left_base_key.0, left_base_key.1 + 1.5);

    let active_right_key = pet.active_key_for_paw(PawSide::Right);
    let right_base_key = active_right_key
        .map(|k| resolve_paw_key_center(kb_quad, orientation, k))
        .unwrap_or_else(|| kb_quad.eval_inner_uv(0.68, 0.45));
    let right_key_pt = (
        right_base_key.0,
        right_base_key.1 - pose.right_paw_lift * MAX_PAW_LIFT_PX
            + pose.right_paw_contact * PAW_PRESS_SINK_PX,
    );
    let right_key_shadow = (right_base_key.0, right_base_key.1 + 1.5);

    let mouse_pt = (
        pointer_anchor.0,
        pointer_anchor.1 + pose.mouse_click_impulse * 3.8,
    );
    let mouse_shadow = (mouse_pt.0, mouse_pt.1 + 1.2);

    let ext_left = left_reach.max(mouse_reach);
    let kb_weight = if left_reach <= 0.001 {
        0.0
    } else if mouse_reach <= 0.001 {
        1.0
    } else {
        (left_reach / (left_reach + mouse_reach * (1.0 - left_reach))).clamp(0.0, 1.0)
    };
    let active_left = lerp_pt2(mouse_pt, left_key_pt, kb_weight);
    let active_left_shadow = lerp_pt2(mouse_shadow, left_key_shadow, kb_weight);
    let tucked_left = layout.tuck_home_paw(-1.0, true);
    let tucked_left_shadow = (tucked_left.0, tucked_left.1 + 1.2);
    let raw_left = (
        tucked_left.0 + (active_left.0 - tucked_left.0) * ext_left,
        tucked_left.1 + (active_left.1 - tucked_left.1) * ext_left
            - 3.4 * ext_left * (1.0 - ext_left),
    );
    let raw_left_shadow = lerp_pt2(tucked_left_shadow, active_left_shadow, ext_left);
    let paw_left = layout.adjust_paw_for_pose(raw_left, -1.0);
    let shadow_left = lerp_pt2(
        (paw_left.0, paw_left.1 + 1.2),
        raw_left_shadow,
        pose_ground_blend,
    );
    let left_lift_frac =
        (pose.left_paw_lift.clamp(0.0, 1.0) * kb_weight * ext_left * pose_ground_blend)
            .clamp(0.0, 1.0);
    let left_contact = (pose.left_paw_contact.clamp(0.0, 1.0) * kb_weight)
        .max(pose.mouse_click_impulse.clamp(0.0, 1.0) * (1.0 - kb_weight * 0.5))
        * ext_left
        * pose_ground_blend;

    let ext_right = right_reach;
    let tucked_right = layout.tuck_home_paw(1.0, true);
    let tucked_right_shadow = (tucked_right.0, tucked_right.1 + 1.2);
    let raw_right = (
        tucked_right.0 + (right_key_pt.0 - tucked_right.0) * ext_right,
        tucked_right.1 + (right_key_pt.1 - tucked_right.1) * ext_right
            - 3.4 * ext_right * (1.0 - ext_right),
    );
    let raw_right_shadow = lerp_pt2(tucked_right_shadow, right_key_shadow, ext_right);
    let paw_right = layout.adjust_paw_for_pose(raw_right, 1.0);
    let shadow_right = lerp_pt2(
        (paw_right.0, paw_right.1 + 1.2),
        raw_right_shadow,
        pose_ground_blend,
    );
    let right_lift_frac =
        (pose.right_paw_lift.clamp(0.0, 1.0) * ext_right * pose_ground_blend).clamp(0.0, 1.0);
    let right_contact = pose.right_paw_contact.clamp(0.0, 1.0) * ext_right * pose_ground_blend;

    (
        ForepawTarget {
            paw_pos: paw_left,
            shadow_pos: shadow_left,
            lift_frac: left_lift_frac,
            contact_impulse: left_contact,
        },
        ForepawTarget {
            paw_pos: paw_right,
            shadow_pos: shadow_right,
            lift_frac: right_lift_frac,
            contact_impulse: right_contact,
        },
    )
}

fn emit_arm_and_paw_analytic(
    emit: &mut impl FnMut(AnalyticPrimitive),
    shoulder: (f32, f32),
    paw: ForepawTarget,
    side_sign: f32,
) {
    let paw_pos = paw.paw_pos;
    let dx = paw_pos.0 - shoulder.0;
    let dy = paw_pos.1 - shoulder.1;
    let len = dx.hypot(dy).max(1.0);
    let tuck_u = ((50.0 - len) / 22.0).clamp(0.0, 1.0);
    let bow = (len * 0.055 + tuck_u * 1.8).min(5.2);
    let mid = (
        (shoulder.0 + paw_pos.0) * 0.5 + side_sign * bow,
        (shoulder.1 + paw_pos.1) * 0.5 - (1.6 - tuck_u * 0.6),
    );
    let squash = 1.0 + paw.contact_impulse.clamp(0.0, 1.0) * 0.18;
    emit(AnalyticPrimitive::Capsule {
        a: shoulder,
        b: mid,
        radius: 12.2,
    });
    emit(AnalyticPrimitive::Capsule {
        a: mid,
        b: paw_pos,
        radius: 10.4,
    });
    emit(AnalyticPrimitive::Ellipse {
        cx: paw_pos.0,
        cy: paw_pos.1,
        rx: 12.2 * squash,
        ry: 11.8,
    });
}

fn emit_speech_bubble_analytic(
    emit: &mut impl FnMut(AnalyticPrimitive),
    bubble: &SpeechBubble,
    anchor_cx: f32,
    anchor_bottom_y: f32,
) {
    if bubble.alpha_factor() <= 0.01 {
        return;
    }
    let font_size = 11.5_f32;
    let line_height = 15.0_f32;
    let max_text_w = 216.0_f32;
    let trimmed = bubble.text.trim();
    let (est_w, lines) = if trimmed.is_empty() {
        (24.0_f32, 1_usize)
    } else {
        let raw_w: f32 = trimmed
            .chars()
            .map(|ch| match ch {
                ' ' => 0.33 * font_size,
                '!' | '.' | ',' | ':' | ';' | '\'' | '|' | 'i' | 'l' | 'I' => 0.38 * font_size,
                'W' | 'M' | '@' | '%' | 'm' | 'w' => 0.80 * font_size,
                c if c.is_ascii() => 0.60 * font_size,
                c if (c as u32) >= 0x1F000 => 1.28 * font_size,
                _ => 1.04 * font_size,
            })
            .sum();
        let line_cnt = ((raw_w / max_text_w).ceil() as usize).clamp(1, 3);
        (raw_w.min(max_text_w).max(18.0), line_cnt)
    };

    let box_w = (est_w + 22.0 + 6.0).clamp(46.0, 260.0);
    let box_h = ((lines as f32) * line_height + 15.0).clamp(28.0, 66.0);
    let box_x = (anchor_cx - box_w * 0.5).clamp(16.0, CANONICAL_LOGICAL_WIDTH - 16.0 - box_w);
    let box_y = (anchor_bottom_y - box_h - 7.0).max(12.0);

    emit(AnalyticPrimitive::RoundedRect {
        rect: DesignRect::new(box_x - 0.8, box_y - 0.8, box_w + 1.6, box_h + 3.0),
        radius: 11.0,
    });
    let tip_x = anchor_cx.clamp(box_x + 14.0, box_x + box_w - 14.0);
    emit(AnalyticPrimitive::Triangle {
        pts: [
            (tip_x - 6.5, box_y + box_h - 1.5),
            (tip_x, box_y + box_h + 6.8),
            (tip_x + 6.5, box_y + box_h - 1.5),
        ],
    });
}

fn emit_inline_chat_analytic(emit: &mut impl FnMut(AnalyticPrimitive)) {
    emit(AnalyticPrimitive::RoundedRect {
        rect: DesignRect::new(19.2, 281.2, 276.6, 29.6),
        radius: 10.5,
    });
}

fn emit_inflated_pill(
    emit: &mut impl FnMut(AnalyticPrimitive),
    rect: DesignRect,
    pad: f32,
    radius: f32,
) {
    emit(AnalyticPrimitive::RoundedRect {
        rect: DesignRect::new(
            rect.x - pad,
            rect.y - pad,
            rect.w + pad * 2.0,
            rect.h + pad * 2.0,
        ),
        radius,
    });
}

fn estimate_key_bubble_width(label: &str) -> f32 {
    if label.eq_ignore_ascii_case("space") {
        return 40.0;
    }
    let char_w: f32 = label
        .chars()
        .map(|c| if c.is_ascii() { 6.2 } else { 10.0 })
        .sum();
    (char_w + 13.0).clamp(22.0, 44.0)
}

/// Deterministically lay out active rising/fading floating keycap bubbles strictly inside
/// `[36.0, 279.0] x [204.0, 256.0]` of canonical `315 x 330` design space.
fn layout_floating_key_bubbles(
    bubbles: &[FloatingKeyBubble],
) -> Vec<(DesignRect, &FloatingKeyBubble)> {
    let visible: Vec<(&FloatingKeyBubble, f32)> = bubbles
        .iter()
        .filter(|b| b.alpha_factor() > 0.01)
        .map(|b| (b, estimate_key_bubble_width(&b.label)))
        .collect();
    if visible.is_empty() {
        return Vec::new();
    }

    let gap = 3.5_f32;
    let total_w: f32 = visible.iter().map(|(_, w)| *w).sum::<f32>()
        + gap * (visible.len().saturating_sub(1) as f32);
    let avg_col = visible
        .iter()
        .map(|(b, _)| b.column_u.clamp(0.0, 1.0))
        .sum::<f32>()
        / (visible.len() as f32);
    let anchor_cx = 104.0 + avg_col * 124.0;
    let min_x = 38.0_f32;
    let max_right = CANONICAL_LOGICAL_WIDTH - 38.0;
    let mut cursor_x = (anchor_cx - total_w * 0.5).clamp(min_x, (max_right - total_w).max(min_x));

    let box_h = 20.0_f32;
    let mut out = Vec::with_capacity(visible.len());
    for (bubble, box_w) in visible {
        let center_y = 242.0 - bubble.rise_offset() * 26.0;
        let rect = DesignRect::new(cursor_x, center_y - box_h * 0.5, box_w, box_h);
        out.push((rect, bubble));
        cursor_x += box_w + gap;
    }
    out
}

fn emit_floating_key_bubbles_analytic(
    emit: &mut impl FnMut(AnalyticPrimitive),
    bubbles: &[FloatingKeyBubble],
) {
    for (rect, bubble) in layout_floating_key_bubbles(bubbles) {
        if bubble.alpha_factor() >= 0.08 {
            emit(AnalyticPrimitive::RoundedRect {
                rect: DesignRect::new(rect.x - 1.0, rect.y - 1.0, rect.w + 2.0, rect.h + 3.2),
                radius: 5.5,
            });
        }
    }
}

fn has_active_scene_overlays_inner(scene: &RenderScene, include_fish_name_tag: bool) -> bool {
    match scene {
        RenderScene::Main(main) => {
            (main.show_key_bubbles && !main.pet.key_bubbles.is_empty())
                || main.pet.active_bubble.is_some()
                || main.inline_chat.is_some()
                || (include_fish_name_tag
                    && main
                        .name_tag
                        .as_deref()
                        .is_some_and(|tag| !tag.trim().is_empty()))
        }
        RenderScene::Guest(guest_scene) => {
            let guest = &guest_scene.guest;
            (guest.show_guest_typing && guest.typing_badge_alpha() > 0.0)
                || guest.chat_bubble.is_some()
                || guest_scene.inline_chat.is_some()
                || (guest_scene.show_name_tag && !guest.nick.trim().is_empty())
                || (include_fish_name_tag
                    && guest_scene
                        .name_tag
                        .as_deref()
                        .is_some_and(|tag| !tag.trim().is_empty()))
        }
    }
}

/// Returns `true` when `scene` has any visible 2D UI overlay (including collar-hung fish name tag).
pub(crate) fn has_active_scene_overlays(scene: &RenderScene) -> bool {
    has_active_scene_overlays_inner(scene, true)
}

/// Returns `true` when `scene` has any visible 2D UI overlay requiring an on-demand 3D
/// **Overlay Quad** pass (speech bubble, `zwp_text_input_v3` inline chat bar, floating keycap
/// bubbles, guest nickname pill, or **Guest Typing Feedback** badge).
///
/// Collar-hung `name_tag`s are rendered natively on the UV-mapped engraved 3D fish plaque, so
/// 3D scenes with only `name_tag` active return `false` and incur **0%** 2D Overlay Quad cost.
pub fn has_active_3d_scene_overlays(scene: &RenderScene) -> bool {
    has_active_scene_overlays_inner(scene, false)
}

/// Draw the shared 2D overlays into `pixmap` (optionally including the 2D fish name tag label).
///
/// Returns `true` if at least one overlay element was painted.
fn draw_scene_overlays(
    pixmap: &mut Pixmap,
    text_engine: &mut TextEngine,
    scene: &RenderScene,
    layout: &SceneLayout,
    vp: &ViewportTransform,
    include_fish_tag_label: bool,
) -> bool {
    match scene {
        RenderScene::Main(main) => draw_main_scene_overlays(
            pixmap,
            text_engine,
            main,
            layout,
            vp,
            include_fish_tag_label,
        ),
        RenderScene::Guest(guest_scene) => draw_guest_scene_overlays(
            pixmap,
            text_engine,
            guest_scene,
            layout,
            vp,
            include_fish_tag_label,
        ),
    }
}

fn draw_main_scene_overlays(
    pixmap: &mut Pixmap,
    text_engine: &mut TextEngine,
    main: &MainPetScene,
    layout: &SceneLayout,
    vp: &ViewportTransform,
    include_main_fish_tag_label: bool,
) -> bool {
    let palette = &layout.palette;
    let pet = &main.pet;
    let mut drew_any = false;

    if main.show_key_bubbles && !pet.key_bubbles.is_empty() {
        draw_floating_key_bubbles(pixmap, text_engine, &pet.key_bubbles, palette, vp);
        drew_any = true;
    }
    if let Some(bubble) = &pet.active_bubble {
        draw_speech_bubble(
            pixmap,
            text_engine,
            bubble,
            layout.head_center.0,
            (layout.crown_pt.1 - 12.0).max(56.0),
            palette,
            vp,
        );
        drew_any = true;
    }
    if let Some(compose) = &main.inline_chat {
        draw_inline_chat_overlay(pixmap, text_engine, compose, palette, vp);
        drew_any = true;
    }
    if include_main_fish_tag_label {
        if let (Some(tag), Some(fish)) = (
            main.name_tag
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty()),
            layout.collar_fish_tag,
        ) {
            draw_fish_tag_engraved_label(
                pixmap,
                text_engine,
                fish,
                tag,
                main.name_tag_material,
                vp,
            );
            drew_any = true;
        }
    }

    drew_any
}

fn draw_guest_scene_overlays(
    pixmap: &mut Pixmap,
    text_engine: &mut TextEngine,
    guest_scene: &GuestPetScene,
    layout: &SceneLayout,
    vp: &ViewportTransform,
    include_guest_fish_tag_label: bool,
) -> bool {
    let palette = &layout.palette;
    let guest = &guest_scene.guest;
    let xf = vp.skia_transform();
    let mut drew_any = false;

    let badge_alpha = guest.typing_badge_alpha();
    if guest.show_guest_typing && badge_alpha > 0.0 {
        draw_guest_typing_badge(
            pixmap,
            TYPING_BADGE_DESIGN_RECT,
            badge_alpha,
            guest.typing_badge_timer_secs,
            xf,
        );
        drew_any = true;
    }
    if let Some(bubble) = &guest.chat_bubble {
        draw_speech_bubble(
            pixmap,
            text_engine,
            bubble,
            layout.head_center.0,
            (layout.crown_pt.1 - 12.0).max(56.0),
            palette,
            vp,
        );
        drew_any = true;
    }
    if let Some(compose) = &guest_scene.inline_chat {
        draw_inline_chat_overlay(pixmap, text_engine, compose, palette, vp);
        drew_any = true;
    } else if guest_scene.show_name_tag && !guest.nick.trim().is_empty() {
        draw_name_tag_pill(
            pixmap,
            text_engine,
            guest.nick.trim(),
            layout.cat_cx,
            palette,
            vp,
        );
        drew_any = true;
    }
    if include_guest_fish_tag_label {
        if let (Some(tag), Some(fish)) = (
            guest_scene
                .name_tag
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty()),
            layout.collar_fish_tag,
        ) {
            draw_fish_tag_engraved_label(
                pixmap,
                text_engine,
                fish,
                tag,
                guest_scene.name_tag_material,
                vp,
            );
            drew_any = true;
        }
    }

    drew_any
}

/// Paint only the active 2D overlays for `scene` into a cleared transparent `pixmap` and apply
/// scene opacity (`MainPetScene.pet.opacity` / `GuestPetScene.opacity`).
pub(crate) fn render_scene_overlays_into(
    pixmap: &mut Pixmap,
    text_engine: &mut TextEngine,
    scene: &RenderScene,
    logical_w: f32,
    logical_h: f32,
) -> bool {
    render_scene_overlays_into_inner(pixmap, text_engine, scene, logical_w, logical_h, true)
}

/// Paint only the active 3D **Overlay Quad** elements for `scene` (speech bubble, inline chat,
/// floating keycap bubbles, guest nickname pill, and **Guest Typing Feedback** badge — excluding
/// collar-hung `name_tag`, which is UV-engraved directly on the 3D fish plaque).
pub(crate) fn render_3d_scene_overlays_into(
    pixmap: &mut Pixmap,
    text_engine: &mut TextEngine,
    scene: &RenderScene,
    logical_w: f32,
    logical_h: f32,
) -> bool {
    render_scene_overlays_into_inner(pixmap, text_engine, scene, logical_w, logical_h, false)
}

fn render_scene_overlays_into_inner(
    pixmap: &mut Pixmap,
    text_engine: &mut TextEngine,
    scene: &RenderScene,
    logical_w: f32,
    logical_h: f32,
    include_fish_name_tag: bool,
) -> bool {
    if !has_active_scene_overlays_inner(scene, include_fish_name_tag) {
        return false;
    }
    let vp = ViewportTransform::new(logical_w, logical_h, pixmap.width(), pixmap.height());
    let layout = SceneLayout::from_scene(scene);
    if !draw_scene_overlays(
        pixmap,
        text_engine,
        scene,
        &layout,
        &vp,
        include_fish_name_tag,
    ) {
        return false;
    }
    let opacity = scene_effective_opacity(scene);
    apply_premultiplied_opacity(pixmap, opacity);
    true
}

#[inline]
pub(crate) fn scene_effective_opacity(scene: &RenderScene) -> f32 {
    let raw = match scene {
        RenderScene::Main(main) => main.pet.opacity,
        RenderScene::Guest(guest_scene) => guest_scene.opacity,
    };
    if raw.is_finite() {
        raw.clamp(0.05, 1.0)
    } else {
        1.0
    }
}

/// Top-level scene renderer painting `RenderScene` into a cleared `tiny_skia::Pixmap`.
pub(crate) fn draw_scene(
    pixmap: &mut Pixmap,
    text_engine: &mut TextEngine,
    sticker_cache: Option<&mut Sticker2dCache>,
    scene: &RenderScene,
    logical_w: f32,
    logical_h: f32,
) {
    let vp = ViewportTransform::new(logical_w, logical_h, pixmap.width(), pixmap.height());
    let layout = SceneLayout::from_scene(scene);

    match scene {
        RenderScene::Main(main) => {
            draw_main_scene(pixmap, text_engine, sticker_cache, main, &layout, &vp)
        }
        RenderScene::Guest(guest) => draw_guest_scene(pixmap, text_engine, guest, &layout, &vp),
    }
}

fn draw_main_scene(
    pixmap: &mut Pixmap,
    text_engine: &mut TextEngine,
    sticker_cache: Option<&mut Sticker2dCache>,
    main: &MainPetScene,
    layout: &SceneLayout,
    vp: &ViewportTransform,
) {
    let pet = &main.pet;
    let palette = &layout.palette;
    let xf = vp.skia_transform();

    // 0. Unified ground contact shadow anchoring cat & desk peripherals
    draw_desk_ground_shadow(pixmap, layout, !main.desk_peripherals_hidden, xf);

    // 1. Multi-mode cubic-Bezier tail behind torso
    draw_tail(
        pixmap,
        palette,
        layout.tail_bezier,
        layout.pose.tail_yowl_amount,
        0.0,
        xf,
    );

    // 2. Continuous pear-shaped mochi head+torso silhouette, rounded ears & 8-breed clipped coat markings
    draw_mochi_cat_body(pixmap, layout, xf);

    // 3. Expressive natural face (2.5D parallax, vertical iris gradient, wide smooth gaze, 5-zone FX)
    draw_cat_face(pixmap, layout, xf);

    // 4. Perspective trapezoid 65% keyboard + Magic Trackpad / mouse (or resting paws in pure mode)
    if let (Some(kb_quad), Some(mp_quad)) = (layout.keyboard_quad, layout.mouse_pad_quad) {
        let mut impact_keys: [&str; 2] = [""; 2];
        let mut impact_len = 0_usize;
        if layout.pose.left_paw_contact > 0.35 {
            if let Some(k) = pet.active_key_for_paw(PawSide::Left) {
                impact_keys[impact_len] = k;
                impact_len += 1;
            }
        }
        if layout.pose.right_paw_contact > 0.35 {
            if let Some(k) = pet.active_key_for_paw(PawSide::Right) {
                impact_keys[impact_len] = k;
                impact_len += 1;
            }
        }
        draw_compact_65_keyboard(
            pixmap,
            palette,
            kb_quad,
            main.keyboard_orientation,
            main.white_keyboard,
            &pet.pressed_keys,
            &impact_keys[..impact_len],
            false,
            xf,
        );
        let pointer_anchor = draw_mouse_or_trackpad(
            pixmap,
            palette,
            mp_quad,
            main.keyboard_orientation,
            main.white_keyboard,
            main.trackpad_enabled,
            pet.cursor_position,
            layout.pose.mouse_click_impulse,
            xf,
        );

        // 4b. Dual-mode swan-neck / hip-wrap 3rd-hand tail-key foreground pass + subtle contact shadow
        let tail_reach = layout.pose.tail_key_reach.clamp(0.0, 1.0)
            * (1.0 - layout.pose.scruff_amount.clamp(0.0, 1.0))
            * (1.0 - layout.pose.sleep_amount.clamp(0.0, 1.0));
        if tail_reach > 0.05 {
            if let Some((tx, ty)) = layout.tail_key_target {
                let contact =
                    tail_reach * (1.0 - 0.45 * layout.pose.tail_key_pat_impulse.clamp(0.0, 1.0));
                let shadow_a = (contact * 82.0).round().clamp(0.0, 110.0) as u8;
                fill_ellipse(
                    pixmap,
                    tx,
                    ty + 1.4,
                    7.4,
                    3.6,
                    [0x08, 0x0B, 0x12, shadow_a],
                    xf,
                );
            }
            draw_tail(
                pixmap,
                palette,
                layout.tail_bezier,
                layout.pose.tail_yowl_amount,
                0.28,
                xf,
            );
        }

        // 5. Tapered plush forelimbs resting low behind keyboard top bezel or striking keycaps/mouse
        draw_main_forepaws(pixmap, layout, kb_quad, pointer_anchor, pet, xf);
    } else {
        let (left_paw, right_paw) = compute_pure_main_forepaws(layout);
        draw_tapered_plush_arm(pixmap, palette, layout.left_shoulder, left_paw, -1.0, xf);
        draw_tapered_plush_arm(pixmap, palette, layout.right_shoulder, right_paw, 1.0, xf);
    }

    // 5a. Slim collar, tiny bell, and damped pendulum fish-shaped name tag (`catNameTags`)
    let fish_label = main
        .name_tag
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if layout.collar_color != CollarColor::None || fish_label.is_some() {
        draw_collar_and_fish_tag(
            pixmap,
            text_engine,
            layout,
            fish_label,
            main.name_tag_material,
            vp,
        );
    }

    // 5aa. Built-in 2D/3D **Wardrobe Loadout** accessories + local `sticker_2d` sidecars
    draw_wardrobe_2d(
        pixmap,
        layout,
        &main.wardrobe,
        main.profile_dir.as_deref(),
        sticker_cache,
        xf,
    );

    // 5b..7. Shared 2D overlays (floating keycap bubbles, speech bubble, inline-chat composer)
    let _ = draw_main_scene_overlays(pixmap, text_engine, main, layout, vp, false);

    let opacity = if pet.opacity.is_finite() {
        pet.opacity.clamp(0.05, 1.0)
    } else {
        1.0
    };
    apply_premultiplied_opacity(pixmap, opacity);
}

fn draw_guest_scene(
    pixmap: &mut Pixmap,
    text_engine: &mut TextEngine,
    guest_scene: &GuestPetScene,
    layout: &SceneLayout,
    vp: &ViewportTransform,
) {
    let guest = &guest_scene.guest;
    let palette = &layout.palette;
    let xf = vp.skia_transform();

    // 0. Subtle grounding shadow
    draw_desk_ground_shadow(pixmap, layout, guest.prop == CompanionProp::Keyboard, xf);

    // 1. Background stage prop under seated guest cat (Cushion / Scratcher)
    draw_guest_under_prop(pixmap, palette, layout.cat_cx, guest.prop, xf);

    // 2. Multi-mode cubic-Bezier tail behind torso
    draw_tail(
        pixmap,
        palette,
        layout.tail_bezier,
        layout.pose.tail_yowl_amount,
        0.0,
        xf,
    );

    // 3. Continuous pear-shaped mochi head+torso silhouette, rounded ears & breed markings
    draw_mochi_cat_body(pixmap, layout, xf);

    // 4. Expressive guest face
    draw_cat_face(pixmap, layout, xf);

    // 5. Foreground companion prop (Keyboard / Book / Cafe) & tapered plush forelimbs
    draw_guest_foreground_prop_and_paws(
        pixmap,
        layout,
        guest,
        guest_scene.keyboard_orientation,
        guest_scene.white_keyboard,
        xf,
    );

    // 5a. Optional guest collar, tiny bell, and synced fish-shaped pendulum name tag
    let fish_label = guest_scene
        .name_tag
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if layout.collar_color != CollarColor::None || fish_label.is_some() {
        draw_collar_and_fish_tag(
            pixmap,
            text_engine,
            layout,
            fish_label,
            guest_scene.name_tag_material,
            vp,
        );
    }

    // 5aa. Synced built-in 2D/3D **Wardrobe Loadout** accessories + `headset` on visiting guest cat
    draw_wardrobe_2d(pixmap, layout, &guest_scene.wardrobe, None, None, xf);

    // 6..8. Shared 2D overlays (Guest Typing Feedback badge, chat bubble, inline chat / nickname pill)
    let _ = draw_guest_scene_overlays(pixmap, text_engine, guest_scene, layout, vp, false);

    let opacity = if guest_scene.opacity.is_finite() {
        guest_scene.opacity.clamp(0.05, 1.0)
    } else {
        1.0
    };
    apply_premultiplied_opacity(pixmap, opacity);
}

fn apply_premultiplied_opacity(pixmap: &mut Pixmap, opacity: f32) {
    if opacity >= 0.999 {
        return;
    }
    let factor = (opacity.clamp(0.0, 1.0) * 255.0).round() as u32;
    for byte in pixmap.data_mut() {
        if *byte != 0 {
            *byte = ((u32::from(*byte) * factor + 127) / 255) as u8;
        }
    }
}

/// Soft ground contact shadow unifying the seated pear-mochi cat and desk keyboard/peripherals.
fn draw_desk_ground_shadow(
    pixmap: &mut Pixmap,
    layout: &SceneLayout,
    has_desk_peripherals: bool,
    xf: Transform,
) {
    let sc = layout.pose.scruff_amount.clamp(0.0, 1.0);
    let ground_fade = 1.0 - sc * 0.65;
    if ground_fade <= 0.02 {
        return;
    }

    if has_desk_peripherals {
        // Whisper-soft wide ambient desk plane halo (< DEFAULT_HIT_ALPHA_THRESHOLD outside silhouettes)
        let halo_a = (18.0 * ground_fade).round() as u8;
        fill_radial_ellipse(
            pixmap,
            layout.cat_cx + 2.0,
            246.0,
            96.0,
            34.0,
            [0x0C, 0x10, 0x18, halo_a],
            [0x0C, 0x10, 0x18, 0],
            xf,
        );
        // Rich cat-to-keyboard contact bridge (covered 100% by cat base & keyboard analytic primitives)
        let bridge_a = (52.0 * ground_fade).round() as u8;
        fill_radial_ellipse(
            pixmap,
            layout.base_pt.0,
            layout.base_pt.1 + 1.8,
            52.0,
            10.5,
            [0x0A, 0x0E, 0x16, bridge_a],
            [0x0A, 0x0E, 0x16, 0],
            xf,
        );
        if layout.mouse_pad_quad.is_some() {
            let pad_a = (17.0 * ground_fade).round() as u8;
            fill_radial_ellipse(
                pixmap,
                49.5,
                253.0,
                32.0,
                24.0,
                [0x0C, 0x10, 0x18, pad_a],
                [0x0C, 0x10, 0x18, 0],
                xf,
            );
        }
    } else {
        // Cozy cat-only base contact shadow strictly above y = 236 (keeps pure-desk band 100% clear)
        let base_a = (38.0 * ground_fade).round() as u8;
        fill_radial_ellipse(
            pixmap,
            layout.base_pt.0,
            layout.base_pt.1 - 1.5,
            42.0,
            7.2,
            [0x0C, 0x10, 0x18, base_a],
            [0x0C, 0x10, 0x18, 0],
            xf,
        );
    }
}

/// Thin gentle breed outline style:
/// - `"black"`: near-lineless subtle velvet rim (`~1.15px`, soft low-contrast rim).
/// - Light/medium breeds: thin soft-tinted outline (`~1.35-1.45px`) blended toward coat fur.
#[inline]
fn coat_outline_style(palette: &BreedPalette) -> (Rgba, f32) {
    match palette.id {
        "black" => ([0x32, 0x35, 0x40, 0x86], 1.15),
        "tuxedo" => ([0x28, 0x2C, 0x36, 0xBA], 1.35),
        _ => {
            let soft = blend_rgba(palette.outline, palette.fur_primary, 0.24);
            (with_alpha(soft, 202), 1.42)
        }
    }
}

/// Soft outline specifically tuned for white/light paws on dark bicolor/tuxedo coats.
#[inline]
fn paw_outline_style(palette: &BreedPalette, paw_color: Rgba) -> (Rgba, f32) {
    if palette.id == "black" {
        return ([0x32, 0x35, 0x40, 0x86], 1.12);
    }
    if palette.id == "tuxedo" && !is_dark_coat(paw_color) {
        return ([0x54, 0x5A, 0x68, 0xB8], 1.32);
    }
    let (col, w) = coat_outline_style(palette);
    (col, (w - 0.08).max(1.25))
}

// ---------------------------------------------------------------------------
// Multi-Mode Cubic-Bezier Plush Tail (with Clipped Rings & Foreground Pass)
// ---------------------------------------------------------------------------

fn build_plush_tail_path(pts: [(f32, f32); 4], t_start: f32, bristle: f32) -> Option<Path> {
    const STEPS: usize = 20;
    let t0 = t_start.clamp(0.0, 0.85);
    let mut left_edge = [(0.0_f32, 0.0_f32); STEPS + 1];
    let mut right_edge = [(0.0_f32, 0.0_f32); STEPS + 1];
    let mut centers = [(0.0_f32, 0.0_f32); STEPS + 1];
    let mut normals = [(0.0_f32, 0.0_f32); STEPS + 1];
    let mut radii = [0.0_f32; STEPS + 1];

    for i in 0..=STEPS {
        let frac = (i as f32) / (STEPS as f32);
        let t = t0 + (1.0 - t0) * frac;
        let c = eval_cubic(pts, t);
        let dt = 0.015_f32;
        let p_prev = eval_cubic(pts, (t - dt).max(0.0));
        let p_next = eval_cubic(pts, (t + dt).min(1.0));
        let tx = p_next.0 - p_prev.0;
        let ty = p_next.1 - p_prev.1;
        let len = tx.hypot(ty).max(1e-4);
        let nx = -ty / len;
        let ny = tx / len;
        let r = (5.5 + 0.85 * (t * PI).sin() - 0.35 * t) * bristle;
        centers[i] = c;
        normals[i] = (nx, ny);
        radii[i] = r;
        left_edge[i] = (c.0 + nx * r, c.1 + ny * r);
        right_edge[i] = (c.0 - nx * r, c.1 - ny * r);
    }

    let mut pb = PathBuilder::new();
    pb.move_to(left_edge[0].0, left_edge[0].1);
    for pt in left_edge.iter().skip(1) {
        pb.line_to(pt.0, pt.1);
    }

    // Smooth rounded semicircular tail tip cap
    let tip_c = centers[STEPS];
    let tip_n = normals[STEPS];
    let tip_t = (-tip_n.1, tip_n.0);
    let tip_r = radii[STEPS];
    for step in 1..=6 {
        let ang = (step as f32 / 7.0) * PI;
        let (sin_a, cos_a) = ang.sin_cos();
        let px = tip_c.0 + tip_n.0 * (tip_r * cos_a) + tip_t.0 * (tip_r * sin_a);
        let py = tip_c.1 + tip_n.1 * (tip_r * cos_a) + tip_t.1 * (tip_r * sin_a);
        pb.line_to(px, py);
    }

    for pt in right_edge.iter().rev() {
        pb.line_to(pt.0, pt.1);
    }

    // Rounded start cap
    let root_c = centers[0];
    let root_n = normals[0];
    let root_t = (root_n.1, -root_n.0);
    let root_r = radii[0];
    for step in 1..=5 {
        let ang = (step as f32 / 6.0) * PI;
        let (sin_a, cos_a) = ang.sin_cos();
        let px = root_c.0 - root_n.0 * (root_r * cos_a) + root_t.0 * (root_r * sin_a);
        let py = root_c.1 - root_n.1 * (root_r * cos_a) + root_t.1 * (root_r * sin_a);
        pb.line_to(px, py);
    }
    pb.close();
    pb.finish()
}

fn draw_tail(
    pixmap: &mut Pixmap,
    palette: &BreedPalette,
    pts: [(f32, f32); 4],
    tail_yowl_u: f32,
    t_start: f32,
    xf: Transform,
) {
    let bristle = 1.0 + tail_yowl_u * 0.20;
    let Some(tail_path) = build_plush_tail_path(pts, t_start, bristle) else {
        return;
    };

    let tail_fur = match palette.pattern {
        BreedPattern::Bicolor | BreedPattern::Siamese => palette.fur_secondary,
        _ => palette.fur_primary,
    };

    fill_path(pixmap, &tail_path, tail_fur, xf, None);

    if let Some(tail_mask) = build_clip_mask(pixmap.width(), pixmap.height(), &tail_path, xf) {
        match palette.pattern {
            BreedPattern::Tabby => {
                for &t in &[0.36_f32, 0.58, 0.79] {
                    if t >= t_start {
                        draw_tail_ring_band(
                            pixmap,
                            pts,
                            t,
                            4.2 * bristle,
                            palette.fur_secondary,
                            xf,
                            Some(&tail_mask),
                        );
                    }
                }
                fill_circle_masked(
                    pixmap,
                    pts[3].0,
                    pts[3].1,
                    7.2 * bristle,
                    palette.fur_secondary,
                    xf,
                    Some(&tail_mask),
                );
            }
            BreedPattern::Calico => {
                // Authentic alternating ginger-orange and dark-charcoal ringed tail clipped cleanly inside tail_mask
                for &(t, width, col) in &[
                    (0.30_f32, 5.4_f32, palette.fur_secondary),
                    (0.53, 5.4, palette.fur_patch_alt),
                    (0.76, 5.2, palette.fur_secondary),
                ] {
                    if t >= t_start - 0.06 {
                        draw_tail_ring_band(
                            pixmap,
                            pts,
                            t,
                            width * bristle,
                            col,
                            xf,
                            Some(&tail_mask),
                        );
                    }
                }
                fill_circle_masked(
                    pixmap,
                    pts[3].0,
                    pts[3].1,
                    7.4 * bristle,
                    palette.fur_patch_alt,
                    xf,
                    Some(&tail_mask),
                );
            }
            BreedPattern::Tuxedo => {
                fill_circle_masked(
                    pixmap,
                    pts[3].0,
                    pts[3].1,
                    6.4 * bristle,
                    palette.belly_muzzle,
                    xf,
                    Some(&tail_mask),
                );
            }
            _ => {}
        }

        // Subtle plush top sheen along tail
        let sheen_col = if is_dark_coat(tail_fur) {
            [0xFF, 0xFF, 0xFF, 18]
        } else {
            [0xFF, 0xFE, 0xFA, 28]
        };
        fill_linear_gradient_path(
            pixmap,
            &tail_path,
            (pts[0].0, pts[0].1 - 36.0),
            (pts[0].0, pts[0].1 + 24.0),
            &[(0.0, sheen_col), (1.0, [0x00, 0x00, 0x00, 18])],
            xf,
            Some(&tail_mask),
        );
    }

    let (outline_col, outline_w) = coat_outline_style(palette);
    stroke_path(
        pixmap,
        &tail_path,
        outline_col,
        (outline_w - 0.08).max(1.10),
        LineCap::Round,
        xf,
        None,
    );

    if tail_yowl_u > 0.08 && t_start <= 0.01 {
        let tip = pts[3];
        let alpha = (tail_yowl_u * 235.0).round() as u8;
        let spark_col = with_alpha(palette.collar_accent, alpha);
        for &(ox, oy, dx, dy) in &[
            (8.0_f32, -10.0_f32, 5.0_f32, -5.0_f32),
            (11.0, -1.0, 6.0, -1.0),
            (2.0, -13.0, 1.5, -6.0),
        ] {
            draw_line(
                pixmap,
                (tip.0 + ox, tip.1 + oy),
                (tip.0 + ox + dx, tip.1 + oy + dy),
                spark_col,
                2.0,
                xf,
            );
        }
    }
}

fn draw_tail_ring_band(
    pixmap: &mut Pixmap,
    pts: [(f32, f32); 4],
    t: f32,
    band_thickness: f32,
    col: Rgba,
    xf: Transform,
    mask: Option<&Mask>,
) {
    let c = eval_cubic(pts, t);
    let p_prev = eval_cubic(pts, (t - 0.02).max(0.0));
    let p_next = eval_cubic(pts, (t + 0.02).min(1.0));
    let tx = p_next.0 - p_prev.0;
    let ty = p_next.1 - p_prev.1;
    let len = tx.hypot(ty).max(1e-4);
    let ux = tx / len;
    let uy = ty / len;
    let nx = -uy;
    let ny = ux;
    if let Some(band_path) = build_oriented_ellipse_path(c, (ux, uy), (nx, ny), band_thickness, 9.5)
    {
        fill_path(pixmap, &band_path, col, xf, mask);
    }
}

// ---------------------------------------------------------------------------
// Continuous Pear-Shaped Mochi Head+Torso Silhouette (`BODY_SLICES`),
// Shorter Rounder Ears, Clipped 8-Breed Markings & Collar Fish Pendulum Tag
// ---------------------------------------------------------------------------

fn draw_mochi_cat_body(pixmap: &mut Pixmap, layout: &SceneLayout, xf: Transform) {
    let palette = &layout.palette;
    let pose = &layout.pose;

    // 1. Rounded grounded / scruff-dangling hind paws peeking at seated pear base
    let hind_paw_color = match palette.pattern {
        BreedPattern::Tuxedo | BreedPattern::Calico => palette.belly_muzzle,
        BreedPattern::Siamese => palette.fur_secondary,
        _ => palette.fur_primary,
    };
    let (hind_outline, hind_outline_w) = paw_outline_style(palette, hind_paw_color);
    let sc = pose.scruff_amount.clamp(0.0, 1.0);
    let foot_rx = 13.8 * (1.0 - sc * 0.12);
    let foot_ry = 9.2 * (1.0 + sc * 0.22);
    for &(fx, fy) in &layout.hind_paws {
        fill_and_stroke_ellipse(
            pixmap,
            fx,
            fy,
            foot_rx,
            foot_ry,
            hind_paw_color,
            hind_outline,
            hind_outline_w,
            xf,
        );
    }

    // 2. Shorter, rounder plush ears (fill extends into head; open outer contour with zero bottom seam!)
    draw_dynamic_ears_fill(pixmap, layout, xf);

    // 3. Continuous seamless pear-shaped mochi head+torso spline (`BODY_SLICES`)
    if let Some(mochi_path) = build_continuous_mochi_path(layout) {
        fill_path(pixmap, &mochi_path, palette.fur_primary, xf, None);

        if let Some(mochi_mask) = build_clip_mask(pixmap.width(), pixmap.height(), &mochi_path, xf)
        {
            draw_parametric_coat_markings(pixmap, layout, xf, Some(&mochi_mask));
            draw_plush_mochi_shading(pixmap, layout, &mochi_path, xf, &mochi_mask);
        } else {
            draw_parametric_coat_markings(pixmap, layout, xf, None);
        }

        let (outline_col, outline_w) = coat_outline_style(palette);
        if let Some(open_body_outline) = build_mochi_outline_without_ear_seams(layout) {
            stroke_path(
                pixmap,
                &open_body_outline,
                outline_col,
                outline_w,
                LineCap::Round,
                xf,
                None,
            );
        }
    }

    // 4. Inner ear pinnae & open rounded ear outlines (connecting vertex-to-vertex with head outline!)
    draw_dynamic_ears_foreground(pixmap, layout, xf);
}

fn build_continuous_mochi_path(layout: &SceneLayout) -> Option<Path> {
    let (sin_h, cos_h) = layout.pose.head_tilt.sin_cos();
    let l0 = layout.left_pts[0];
    let l1 = layout.left_pts[1];
    let r0 = layout.right_pts[0];
    let r1 = layout.right_pts[1];
    let mid_l01 = ((l0.0 + l1.0) * 0.5, (l0.1 + l1.1) * 0.5);
    let mid_r01 = ((r0.0 + r1.0) * 0.5, (r0.1 + r1.1) * 0.5);
    let crown_ctrl = (
        layout.crown_pt.0 + 1.8 * sin_h,
        layout.crown_pt.1 - 1.8 * cos_h,
    );
    let crown_left = layout.crown_left;
    let crown_right = layout.crown_right;

    let mut pb = PathBuilder::new();
    pb.move_to(mid_l01.0, mid_l01.1);
    pb.quad_to(l0.0, l0.1, crown_left.0, crown_left.1);
    pb.quad_to(crown_ctrl.0, crown_ctrl.1, crown_right.0, crown_right.1);
    pb.quad_to(r0.0, r0.1, mid_r01.0, mid_r01.1);

    for i in 1..10 {
        let p0 = layout.right_pts[i];
        let p1 = layout.right_pts[i + 1];
        pb.quad_to(p0.0, p0.1, (p0.0 + p1.0) * 0.5, (p0.1 + p1.1) * 0.5);
    }
    let last_r = layout.right_pts[10];
    let last_l = layout.left_pts[10];
    pb.line_to(last_r.0, last_r.1);
    pb.quad_to(layout.base_pt.0, layout.base_pt.1 + 4.2, last_l.0, last_l.1);

    for i in (1..=9).rev() {
        let p0 = layout.left_pts[i];
        let p1 = layout.left_pts[i - 1];
        pb.quad_to(p0.0, p0.1, (p0.0 + p1.0) * 0.5, (p0.1 + p1.1) * 0.5);
    }
    pb.close();
    pb.finish()
}

/// Build the outer body & central-crown outline while leaving the two ear-root intervals open
/// (`mid_l01..crown_left` and `crown_right..mid_r01`) so ears merge seamlessly into the head!
fn build_mochi_outline_without_ear_seams(layout: &SceneLayout) -> Option<Path> {
    let (sin_h, cos_h) = layout.pose.head_tilt.sin_cos();
    let l0 = layout.left_pts[0];
    let l1 = layout.left_pts[1];
    let r0 = layout.right_pts[0];
    let r1 = layout.right_pts[1];
    let mid_l01 = ((l0.0 + l1.0) * 0.5, (l0.1 + l1.1) * 0.5);
    let mid_r01 = ((r0.0 + r1.0) * 0.5, (r0.1 + r1.1) * 0.5);
    let crown_ctrl = (
        layout.crown_pt.0 + 1.8 * sin_h,
        layout.crown_pt.1 - 1.8 * cos_h,
    );

    let mut pb = PathBuilder::new();
    // 1. Central forehead crown bridge between left and right inner ear bases
    pb.move_to(layout.crown_left.0, layout.crown_left.1);
    pb.quad_to(
        crown_ctrl.0,
        crown_ctrl.1,
        layout.crown_right.0,
        layout.crown_right.1,
    );

    // 2. Continuous cheek -> pear thigh -> cozy base -> pear thigh -> cheek contour
    pb.move_to(mid_r01.0, mid_r01.1);
    for i in 1..10 {
        let p0 = layout.right_pts[i];
        let p1 = layout.right_pts[i + 1];
        pb.quad_to(p0.0, p0.1, (p0.0 + p1.0) * 0.5, (p0.1 + p1.1) * 0.5);
    }
    let last_r = layout.right_pts[10];
    let last_l = layout.left_pts[10];
    pb.line_to(last_r.0, last_r.1);
    pb.quad_to(layout.base_pt.0, layout.base_pt.1 + 4.2, last_l.0, last_l.1);
    for i in (1..=9).rev() {
        let p0 = layout.left_pts[i];
        let p1 = layout.left_pts[i - 1];
        pb.quad_to(p0.0, p0.1, (p0.0 + p1.0) * 0.5, (p0.1 + p1.1) * 0.5);
    }
    pb.line_to(mid_l01.0, mid_l01.1);
    pb.finish()
}

fn ear_fur_color(palette: &BreedPalette, ear_idx: usize) -> Rgba {
    match palette.pattern {
        BreedPattern::Bicolor | BreedPattern::Siamese => palette.fur_secondary,
        BreedPattern::Calico => {
            if ear_idx == 0 {
                palette.fur_secondary
            } else {
                palette.fur_patch_alt
            }
        }
        _ => palette.fur_primary,
    }
}

fn draw_dynamic_ears_fill(pixmap: &mut Pixmap, layout: &SceneLayout, xf: Transform) {
    let palette = &layout.palette;
    for (idx, ear) in layout.ears.iter().enumerate() {
        let ear_fur = ear_fur_color(palette, idx);
        let mut fill_pb = PathBuilder::new();
        fill_pb.move_to(ear.root_outer.0, ear.root_outer.1);
        fill_pb.line_to(ear.base_outer.0, ear.base_outer.1);
        fill_pb.cubic_to(
            ear.outer_c1.0,
            ear.outer_c1.1,
            ear.outer_c2.0,
            ear.outer_c2.1,
            ear.tip.0,
            ear.tip.1,
        );
        fill_pb.cubic_to(
            ear.inner_c1.0,
            ear.inner_c1.1,
            ear.inner_c2.0,
            ear.inner_c2.1,
            ear.base_inner.0,
            ear.base_inner.1,
        );
        fill_pb.line_to(ear.root_inner.0, ear.root_inner.1);
        fill_pb.close();

        if let Some(fill_p) = fill_pb.finish() {
            fill_path(pixmap, &fill_p, ear_fur, xf, None);
        }
    }
}

fn draw_dynamic_ears_foreground(pixmap: &mut Pixmap, layout: &SceneLayout, xf: Transform) {
    let palette = &layout.palette;
    let (outline_col, outline_w) = coat_outline_style(palette);

    for ear in &layout.ears {
        // Soft rounded inner ear pinna
        let mut inner = PathBuilder::new();
        inner.move_to(ear.inner_outer.0, ear.inner_outer.1);
        let ic_out = (
            (ear.inner_outer.0 + ear.inner_tip.0) * 0.5 + ear.side_sign * 1.4,
            (ear.inner_outer.1 + ear.inner_tip.1) * 0.5 - 1.2,
        );
        let ic_in = (
            (ear.inner_tip.0 + ear.inner_base.0) * 0.5 - ear.side_sign * 0.8,
            (ear.inner_tip.1 + ear.inner_base.1) * 0.5 - 1.0,
        );
        inner.quad_to(ic_out.0, ic_out.1, ear.inner_tip.0, ear.inner_tip.1);
        inner.quad_to(ic_in.0, ic_in.1, ear.inner_base.0, ear.inner_base.1);
        inner.quad_to(
            (ear.inner_base.0 + ear.inner_outer.0) * 0.5,
            (ear.inner_base.1 + ear.inner_outer.1) * 0.5 + 1.4,
            ear.inner_outer.0,
            ear.inner_outer.1,
        );
        inner.close();
        if let Some(inner_path) = inner.finish() {
            fill_path(
                pixmap,
                &inner_path,
                with_alpha(palette.inner_ear, 232),
                xf,
                None,
            );
        }

        // Open cubic-Bezier rounded ear contour (zero closed bottom seam!)
        let mut open_edge = PathBuilder::new();
        open_edge.move_to(ear.base_outer.0, ear.base_outer.1);
        open_edge.cubic_to(
            ear.outer_c1.0,
            ear.outer_c1.1,
            ear.outer_c2.0,
            ear.outer_c2.1,
            ear.tip.0,
            ear.tip.1,
        );
        open_edge.cubic_to(
            ear.inner_c1.0,
            ear.inner_c1.1,
            ear.inner_c2.0,
            ear.inner_c2.1,
            ear.base_inner.0,
            ear.base_inner.1,
        );
        if let Some(edge_path) = open_edge.finish() {
            stroke_path(
                pixmap,
                &edge_path,
                outline_col,
                outline_w,
                LineCap::Round,
                xf,
                None,
            );
        }
    }
}

/// Soft top-light & grounded bottom-contact AO shading across the pear-shaped mochi silhouette.
fn draw_plush_mochi_shading(
    pixmap: &mut Pixmap,
    layout: &SceneLayout,
    mochi_path: &Path,
    xf: Transform,
    mochi_mask: &Mask,
) {
    let palette = &layout.palette;
    let dark = is_dark_coat(palette.fur_primary);

    // 1. Soft top crown/forehead plush highlight
    let top_light = if dark {
        [0xFF, 0xFF, 0xFF, 24]
    } else {
        [0xFF, 0xFE, 0xFA, 34]
    };
    let mid_light = if dark {
        [0xFF, 0xFF, 0xFF, 7]
    } else {
        [0xFF, 0xFE, 0xFA, 9]
    };
    fill_linear_gradient_path(
        pixmap,
        mochi_path,
        (layout.crown_pt.0, layout.crown_pt.1 - 3.0),
        (layout.head_center.0, layout.head_center.1 + 26.0),
        &[
            (0.0, top_light),
            (0.48, mid_light),
            (1.0, with_alpha(top_light, 0)),
        ],
        xf,
        Some(mochi_mask),
    );

    // 2. Subtle velvet belly sheen on solid black cat so pear form reads cleanly without heavy lines
    if palette.id == "black" {
        let belly = layout.pose.spine_point_in(
            0.70,
            layout.cat_cx,
            CANONICAL_CAT_TOP_Y,
            CANONICAL_CAT_HEIGHT,
        );
        fill_radial_ellipse_masked(
            pixmap,
            belly.0,
            belly.1 - 4.0,
            40.0,
            34.0,
            [0x2B, 0x2A, 0x33, 46],
            [0x14, 0x13, 0x14, 0],
            xf,
            Some(mochi_mask),
        );
    }

    // 3. Soft bottom-contact Ambient Occlusion (starts below y ≈ 176 so upper chest stays crisp & pure)
    let ao_rgb = if dark {
        [0x05, 0x05, 0x09]
    } else {
        let tint = blend_rgba(palette.outline, palette.fur_primary, 0.35);
        [tint[0], tint[1], tint[2]]
    };
    let ao_peak = if dark { 58_u8 } else { 42_u8 };
    fill_linear_gradient_path(
        pixmap,
        mochi_path,
        (layout.base_pt.0, layout.base_pt.1 - 50.0),
        (layout.base_pt.0, layout.base_pt.1 + 4.0),
        &[
            (0.0, [ao_rgb[0], ao_rgb[1], ao_rgb[2], 0]),
            (0.56, [ao_rgb[0], ao_rgb[1], ao_rgb[2], ao_peak / 3]),
            (1.0, [ao_rgb[0], ao_rgb[1], ao_rgb[2], ao_peak]),
        ],
        xf,
        Some(mochi_mask),
    );
}

fn draw_parametric_coat_markings(
    pixmap: &mut Pixmap,
    layout: &SceneLayout,
    xf: Transform,
    mask: Option<&Mask>,
) {
    let palette = &layout.palette;
    let pose = &layout.pose;
    let belly_sp = pose.spine_point_in(
        0.73,
        layout.cat_cx,
        CANONICAL_CAT_TOP_Y,
        CANONICAL_CAT_HEIGHT,
    );
    let chest_sp = pose.spine_point_in(
        0.54,
        layout.cat_cx,
        CANONICAL_CAT_TOP_Y,
        CANONICAL_CAT_HEIGHT,
    );
    let swell = pose.belly_swell * (1.0 + pose.squash * 0.048);
    let muzzle_pt = layout.face_pt(0.0, 16.5);
    let crown_sheen = layout.head_pt(0.0, -17.5);

    match palette.pattern {
        BreedPattern::Solid => {
            fill_ellipse_masked(
                pixmap,
                crown_sheen.0,
                crown_sheen.1,
                18.0,
                5.2,
                with_alpha(palette.fur_secondary, 155),
                xf,
                mask,
            );
            fill_ellipse_masked(
                pixmap,
                muzzle_pt.0,
                muzzle_pt.1,
                16.8,
                10.8,
                palette.belly_muzzle,
                xf,
                mask,
            );
            fill_ellipse_masked(
                pixmap,
                belly_sp.0,
                belly_sp.1 + 1.5,
                22.8 * swell,
                26.5,
                palette.belly_muzzle,
                xf,
                mask,
            );
        }
        BreedPattern::Bicolor => {
            // Ragdoll inverted-V bicolor mask wrapping seamlessly from ear roots over outer cheeks
            for &(sign, side_pts, crown_anchor) in &[
                (-1.0_f32, &layout.left_pts, layout.crown_left),
                (1.0, &layout.right_pts, layout.crown_right),
            ] {
                let top_center = layout.head_pt(sign * 2.2, -22.5);
                let inner_eye = layout.face_pt(sign * 8.6, -2.5);
                let lower_cheek = layout.face_pt(sign * 23.5, 16.5);
                let mut patch = PathBuilder::new();
                patch.move_to(top_center.0, top_center.1);
                patch.line_to(crown_anchor.0, crown_anchor.1 - 2.0);
                patch.line_to(side_pts[0].0 + sign * 4.0, side_pts[0].1 - 3.0);
                patch.line_to(side_pts[2].0 + sign * 4.0, side_pts[2].1 + 2.0);
                patch.quad_to(
                    lower_cheek.0,
                    lower_cheek.1 + 2.5,
                    inner_eye.0,
                    inner_eye.1 + 7.5,
                );
                patch.quad_to(
                    inner_eye.0 - sign * 2.0,
                    inner_eye.1 - 4.0,
                    top_center.0,
                    top_center.1,
                );
                patch.close();
                if let Some(p) = patch.finish() {
                    fill_path(pixmap, &p, palette.fur_secondary, xf, mask);
                }
            }
            fill_ellipse_masked(
                pixmap,
                muzzle_pt.0,
                muzzle_pt.1,
                19.2,
                12.4,
                palette.belly_muzzle,
                xf,
                mask,
            );
            fill_ellipse_masked(
                pixmap,
                belly_sp.0,
                belly_sp.1 + 1.0,
                27.0 * swell,
                29.5,
                palette.belly_muzzle,
                xf,
                mask,
            );
        }
        BreedPattern::Tabby => {
            fill_ellipse_masked(
                pixmap,
                muzzle_pt.0,
                muzzle_pt.1 + 0.5,
                19.0,
                11.8,
                palette.belly_muzzle,
                xf,
                mask,
            );
            fill_ellipse_masked(
                pixmap,
                belly_sp.0,
                belly_sp.1 + 2.0,
                23.2 * swell,
                27.5,
                palette.belly_muzzle,
                xf,
                mask,
            );
            // Forehead tabby "M" stripes rotating with head_tilt + parallax
            for &(ox, top_y, bot_y, w) in &[
                (0.0_f32, -21.5_f32, -10.2_f32, 2.6_f32),
                (-8.6, -20.2, -11.0, 2.3),
                (8.6, -20.2, -11.0, 2.3),
            ] {
                draw_line_masked(
                    pixmap,
                    layout.face_pt(ox * 0.85, top_y),
                    layout.face_pt(ox * 0.65, bot_y),
                    palette.fur_secondary,
                    w,
                    xf,
                    mask,
                );
            }
            // Cheek tiger stripes clipped cleanly inside head silhouette
            for &sign in &[-1.0_f32, 1.0] {
                draw_line_masked(
                    pixmap,
                    layout.face_pt(sign * 29.2, 4.2),
                    layout.face_pt(sign * 42.5, 2.0),
                    palette.fur_secondary,
                    2.1,
                    xf,
                    mask,
                );
                draw_line_masked(
                    pixmap,
                    layout.face_pt(sign * 28.5, 9.8),
                    layout.face_pt(sign * 42.0, 10.8),
                    palette.fur_secondary,
                    2.1,
                    xf,
                    mask,
                );
            }
            // Deformable spine-anchored flank stripes clipped cleanly inside pear body
            for &(t_row, half_off, w) in &[
                (0.60_f32, 36.5_f32, 10.5_f32),
                (0.71, 41.0, 12.0),
                (0.82, 42.5, 11.0),
            ] {
                let sp = pose.spine_point_in(
                    t_row,
                    layout.cat_cx,
                    CANONICAL_CAT_TOP_Y,
                    CANONICAL_CAT_HEIGHT,
                );
                for &sign in &[-1.0_f32, 1.0] {
                    fill_ellipse_masked(
                        pixmap,
                        sp.0 + sign * half_off * swell,
                        sp.1,
                        w,
                        2.9,
                        palette.fur_secondary,
                        xf,
                        mask,
                    );
                }
            }
        }
        BreedPattern::Calico => {
            // Authentic Calico color blocking clipped strictly inside `mochi_path`:
            // 1. Viewer-left warm ginger-orange temple/cheek patch flowing seamlessly from left orange ear
            {
                let mut left_head = PathBuilder::new();
                let crown_in = layout.head_pt(-8.5, -22.5);
                let brow_in = layout.face_pt(-11.8, -5.0);
                let cheek_in = layout.face_pt(-24.5, 14.5);
                left_head.move_to(crown_in.0, crown_in.1);
                left_head.line_to(layout.left_pts[0].0 - 6.0, layout.left_pts[0].1 - 4.0);
                left_head.line_to(layout.left_pts[2].0 - 6.0, layout.left_pts[2].1 + 3.0);
                left_head.quad_to(cheek_in.0, cheek_in.1 + 3.0, brow_in.0, brow_in.1 + 6.5);
                left_head.quad_to(brow_in.0 + 1.5, brow_in.1 - 5.5, crown_in.0, crown_in.1);
                left_head.close();
                if let Some(p) = left_head.finish() {
                    fill_path(pixmap, &p, palette.fur_secondary, xf, mask);
                }
            }

            // 2. Viewer-right dark charcoal temple/cheek patch flowing seamlessly from right charcoal ear
            {
                let mut right_head = PathBuilder::new();
                let crown_in = layout.head_pt(9.5, -22.5);
                let brow_in = layout.face_pt(13.0, -5.5);
                let cheek_in = layout.face_pt(25.5, 12.2);
                right_head.move_to(crown_in.0, crown_in.1);
                right_head.line_to(layout.right_pts[0].0 + 6.0, layout.right_pts[0].1 - 4.0);
                right_head.line_to(layout.right_pts[2].0 + 6.0, layout.right_pts[2].1 + 1.0);
                right_head.quad_to(cheek_in.0, cheek_in.1 + 2.0, brow_in.0, brow_in.1 + 5.5);
                right_head.quad_to(brow_in.0 - 1.5, brow_in.1 - 5.5, crown_in.0, crown_in.1);
                right_head.close();
                if let Some(p) = right_head.finish() {
                    fill_path(pixmap, &p, palette.fur_patch_alt, xf, mask);
                }
            }

            // 3. Viewer-left warm ginger-orange flank/thigh patch (leaving central chest & belly crisp white!)
            let left_flank_sp = pose.spine_point_in(
                0.73,
                layout.cat_cx,
                CANONICAL_CAT_TOP_Y,
                CANONICAL_CAT_HEIGHT,
            );
            fill_ellipse_masked(
                pixmap,
                left_flank_sp.0 - 39.5 * swell,
                left_flank_sp.1 + 2.0,
                19.5 * swell,
                25.5,
                palette.fur_secondary,
                xf,
                mask,
            );

            // 4. Viewer-right dark charcoal flank/hip patch (asymmetric & balanced, crisp white chest!)
            let right_flank_sp = pose.spine_point_in(
                0.78,
                layout.cat_cx,
                CANONICAL_CAT_TOP_Y,
                CANONICAL_CAT_HEIGHT,
            );
            fill_ellipse_masked(
                pixmap,
                right_flank_sp.0 + 40.5 * swell,
                right_flank_sp.1 + 1.0,
                18.5 * swell,
                22.5,
                palette.fur_patch_alt,
                xf,
                mask,
            );
        }
        BreedPattern::Tuxedo => {
            // Crisp white inverted-V muzzle blaze + tuxedo dress-shirt chest bib
            let top = layout.face_pt(0.0, 0.2);
            let br = layout.face_pt(18.8, 25.0);
            let bot = layout.face_pt(0.0, 29.0);
            let bl = layout.face_pt(-18.8, 25.0);
            let mut blaze = PathBuilder::new();
            blaze.move_to(top.0, top.1);
            blaze.quad_to(br.0 + 2.5, (top.1 + br.1) * 0.5, br.0, br.1);
            blaze.quad_to(bot.0, bot.1, bl.0, bl.1);
            blaze.quad_to(bl.0 - 2.5, (top.1 + bl.1) * 0.5, top.0, top.1);
            blaze.close();
            if let Some(p) = blaze.finish() {
                fill_path(pixmap, &p, palette.belly_muzzle, xf, mask);
            }

            let mut bib = PathBuilder::new();
            let bw = 19.2 * swell;
            bib.move_to(chest_sp.0 - bw, chest_sp.1 - 4.0);
            bib.quad_to(
                chest_sp.0,
                chest_sp.1 + 2.0,
                chest_sp.0 + bw,
                chest_sp.1 - 4.0,
            );
            bib.quad_to(
                belly_sp.0 + bw * 1.24,
                belly_sp.1 + 14.0,
                belly_sp.0,
                belly_sp.1 + 31.0,
            );
            bib.quad_to(
                belly_sp.0 - bw * 1.24,
                belly_sp.1 + 14.0,
                chest_sp.0 - bw,
                chest_sp.1 - 4.0,
            );
            bib.close();
            if let Some(p) = bib.finish() {
                fill_path(pixmap, &p, palette.belly_muzzle, xf, mask);
            }
        }
        BreedPattern::Siamese => {
            // Soft feathered Siamese seal-point facial mask + warm fawn belly highlight
            fill_ellipse_masked(
                pixmap,
                belly_sp.0,
                belly_sp.1 + 2.0,
                25.0 * swell,
                26.0,
                with_alpha(palette.belly_muzzle, 175),
                xf,
                mask,
            );
            let mask_c = layout.face_pt(0.0, 5.2);
            fill_radial_ellipse_masked(
                pixmap,
                mask_c.0,
                mask_c.1,
                34.5,
                21.5,
                palette.fur_secondary,
                with_alpha(palette.fur_secondary, 0),
                xf,
                mask,
            );
            fill_ellipse_masked(
                pixmap,
                mask_c.0,
                mask_c.1 + 1.0,
                24.5,
                15.0,
                with_alpha(palette.fur_secondary, 228),
                xf,
                mask,
            );
        }
    }
}

fn fish_tag_material_palette(material: NameTagMaterial) -> (Rgba, Rgba, Rgba, Rgba) {
    // Returns (body_fill, top_sheen, rim_stroke, engraved_text)
    match material {
        NameTagMaterial::Silver => (
            [0xE6, 0xEC, 0xF3, 0xFF],
            [0xFF, 0xFF, 0xFF, 0xB8],
            [0x78, 0x85, 0x97, 0xFF],
            [0x22, 0x2A, 0x36, 0xFA],
        ),
        NameTagMaterial::Gold => (
            [0xF7, 0xD4, 0x6A, 0xFF],
            [0xFF, 0xF5, 0xC0, 0xBC],
            [0xA3, 0x76, 0x1B, 0xFF],
            [0x42, 0x2B, 0x07, 0xFA],
        ),
        NameTagMaterial::Rose => (
            [0xF2, 0xBD, 0xB8, 0xFF],
            [0xFF, 0xE8, 0xE5, 0xB4],
            [0xA3, 0x66, 0x62, 0xFF],
            [0x47, 0x21, 0x21, 0xFA],
        ),
        NameTagMaterial::Cobalt => (
            [0x2E, 0x5E, 0xB8, 0xFF],
            [0x78, 0xA5, 0xF7, 0x85],
            [0x1A, 0x37, 0x73, 0xFF],
            [0xF5, 0xF8, 0xFF, 0xFC],
        ),
        NameTagMaterial::Obsidian => (
            [0x22, 0x26, 0x30, 0xFF],
            [0x56, 0x60, 0x75, 0x7E],
            [0x52, 0x5B, 0x6E, 0xFF],
            [0xF1, 0xF5, 0xF9, 0xFC],
        ),
        NameTagMaterial::Cream => (
            [0xFA, 0xF3, 0xE3, 0xFF],
            [0xFF, 0xFF, 0xFF, 0xBE],
            [0x9E, 0x8C, 0x74, 0xFF],
            [0x3B, 0x2F, 0x24, 0xFA],
        ),
        NameTagMaterial::Crimson => (
            [0xC4, 0x33, 0x3B, 0xFF],
            [0xF2, 0x79, 0x80, 0x88],
            [0x7A, 0x1A, 0x21, 0xFF],
            [0xFF, 0xF7, 0xF3, 0xFC],
        ),
    }
}

/// Draw the slim neck collar, tiny golden bell, and optional collar-hung fish-shaped pendulum
/// name tag (`catNameTags`) swinging smoothly with `pose.tag_swing_angle`.
fn draw_collar_and_fish_tag(
    pixmap: &mut Pixmap,
    text_engine: &mut TextEngine,
    layout: &SceneLayout,
    fish_label: Option<&str>,
    material: NameTagMaterial,
    vp: &ViewportTransform,
) {
    let xf = vp.skia_transform();
    let nl = layout.left_pts[3];
    let nr = layout.right_pts[3];
    let mid_x = (nl.0 + nr.0) * 0.5;
    let mid_y = (nl.1 + nr.1) * 0.5 + 3.6;

    let (strap_fill, strap_edge) = layout
        .collar_color
        .strap_colors()
        .unwrap_or(([0x42, 0x3B, 0x40, 0xF2], [0x26, 0x21, 0x25, 0xF5]));

    // 1. Slim curved collar strap hugging the neck slice
    let mut strap = PathBuilder::new();
    strap.move_to(nl.0 + 4.5, nl.1 + 0.8);
    strap.quad_to(mid_x, mid_y + 3.6, nr.0 - 4.5, nr.1 + 0.8);
    if let Some(p) = strap.finish() {
        stroke_path(pixmap, &p, strap_edge, 4.4, LineCap::Round, xf, None);
        stroke_path(pixmap, &p, strap_fill, 2.8, LineCap::Round, xf, None);
    }

    let bell_sway =
        (layout.pose.scruff_swing * 1.8 + layout.pose.typing_sway * 1.1).clamp(-3.5, 3.5);
    let pivot = layout
        .collar_fish_tag
        .map_or((mid_x + bell_sway, mid_y + 3.6), |f| f.pivot);

    // 2. If fish-shaped pendulum name tag is visible, draw soft chest drop shadow + jump ring + fish charm
    if let (Some(label), Some(fish)) = (fish_label, layout.collar_fish_tag) {
        let (body_fill, top_sheen, rim_col, text_col) = fish_tag_material_palette(material);
        let tilt = -fish.swing_angle * 0.65;
        let (sin_t, cos_t) = tilt.sin_cos();
        let map_fish = |lx: f32, ly: f32| -> (f32, f32) {
            (
                fish.center.0 + lx * cos_t - ly * sin_t,
                fish.center.1 + lx * sin_t + ly * cos_t,
            )
        };

        // Soft chest contact shadow under the swinging fish pendant
        fill_ellipse(
            pixmap,
            fish.center.0 + 0.8,
            fish.center.1 + 2.0,
            fish.half_w * 0.94,
            fish.half_h * 0.92,
            [0x0A, 0x0C, 0x14, 0x34],
            xf,
        );

        // Metallic jump-ring linking collar bell pivot to fish dorsal eyelet
        let eyelet = map_fish(-2.0, -fish.half_h + 0.4);
        draw_line(pixmap, (pivot.0, pivot.1 + 2.2), eyelet, rim_col, 1.5, xf);
        fill_and_stroke_circle(pixmap, eyelet.0, eyelet.1, 2.0, body_fill, rim_col, 1.0, xf);

        // Build horizontal plump fish silhouette (rounded nose on left, plump body, flared V-tail on right)
        let hw = fish.half_w;
        let hh = fish.half_h;
        let nose = map_fish(-hw, 0.0);
        let dorsal_c1 = map_fish(-hw * 0.72, -hh * 1.15);
        let dorsal_c2 = map_fish(hw * 0.16, -hh * 1.08);
        let peduncle_top = map_fish(hw * 0.56, -hh * 0.36);
        let tail_top = map_fish(hw, -hh * 0.84);
        let tail_notch = map_fish(hw * 0.78, 0.0);
        let tail_bot = map_fish(hw, hh * 0.84);
        let peduncle_bot = map_fish(hw * 0.56, hh * 0.36);
        let ventral_c2 = map_fish(hw * 0.16, hh * 1.08);
        let ventral_c1 = map_fish(-hw * 0.72, hh * 1.15);

        let mut fish_pb = PathBuilder::new();
        fish_pb.move_to(nose.0, nose.1);
        fish_pb.cubic_to(
            dorsal_c1.0,
            dorsal_c1.1,
            dorsal_c2.0,
            dorsal_c2.1,
            peduncle_top.0,
            peduncle_top.1,
        );
        fish_pb.quad_to(
            (peduncle_top.0 + tail_top.0) * 0.5,
            (peduncle_top.1 + tail_top.1) * 0.5 - 0.8,
            tail_top.0,
            tail_top.1,
        );
        fish_pb.quad_to(
            tail_notch.0 + 1.2 * cos_t,
            tail_notch.1 + 1.2 * sin_t,
            tail_notch.0,
            tail_notch.1,
        );
        fish_pb.quad_to(
            tail_notch.0 + 1.2 * cos_t,
            tail_notch.1 + 1.2 * sin_t,
            tail_bot.0,
            tail_bot.1,
        );
        fish_pb.quad_to(
            (peduncle_bot.0 + tail_bot.0) * 0.5,
            (peduncle_bot.1 + tail_bot.1) * 0.5 + 0.8,
            peduncle_bot.0,
            peduncle_bot.1,
        );
        fish_pb.cubic_to(
            ventral_c2.0,
            ventral_c2.1,
            ventral_c1.0,
            ventral_c1.1,
            nose.0,
            nose.1,
        );
        fish_pb.close();

        if let Some(fish_path) = fish_pb.finish() {
            fill_path(pixmap, &fish_path, body_fill, xf, None);
            if let Some(fish_mask) =
                build_clip_mask(pixmap.width(), pixmap.height(), &fish_path, xf)
            {
                let top_pt = map_fish(0.0, -hh);
                let bot_pt = map_fish(0.0, hh);
                fill_linear_gradient_path(
                    pixmap,
                    &fish_path,
                    top_pt,
                    bot_pt,
                    &[(0.0, top_sheen), (0.55, with_alpha(top_sheen, 0))],
                    xf,
                    Some(&fish_mask),
                );
            }
            stroke_path(pixmap, &fish_path, rim_col, 1.25, LineCap::Round, xf, None);
        }

        // Tiny stamped fish eye dot & gill arc near the left nose
        let eye_pt = map_fish(-hw + 6.4, -1.2);
        fill_circle(
            pixmap,
            eye_pt.0,
            eye_pt.1,
            1.25,
            with_alpha(text_col, 210),
            xf,
        );

        // Engraved pet name inside the plump fish body
        draw_fish_tag_engraved_label(pixmap, text_engine, fish, label, material, vp);
    }

    // 3. Tiny golden bell resting right over the collar clasp
    fill_and_stroke_circle(
        pixmap,
        pivot.0,
        pivot.1,
        3.2,
        [0xFF, 0xDC, 0x6A, 0xFF],
        strap_edge,
        1.1,
        xf,
    );
    fill_circle(
        pixmap,
        pivot.0 - 0.9,
        pivot.1 - 1.0,
        0.9,
        [0xFF, 0xFA, 0xD6, 0xE0],
        xf,
    );
    fill_circle(pixmap, pivot.0, pivot.1 + 1.0, 0.85, strap_edge, xf);
}

// ---------------------------------------------------------------------------
// 2D Built-In Wardrobe Loadout (12 Official Slotted Accessories + Headset)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct LocalFrame2d {
    origin: (f32, f32),
    sin_a: f32,
    cos_a: f32,
    scale: f32,
}

impl LocalFrame2d {
    #[inline]
    fn new(origin: (f32, f32), angle_rad: f32, scale: f32) -> Self {
        let (sin_a, cos_a) = angle_rad.sin_cos();
        Self {
            origin,
            sin_a,
            cos_a,
            scale: scale.clamp(0.5, 1.8),
        }
    }

    #[inline]
    fn child(self, lx: f32, ly: f32, d_angle: f32) -> Self {
        let mapped = self.map_pt(lx, ly);
        let base_ang = self.sin_a.atan2(self.cos_a);
        Self::new(mapped, base_ang + d_angle, self.scale)
    }

    #[inline]
    fn skia_transform(self, viewport_xf: Transform) -> Transform {
        let sc = self.scale;
        let local_xf = Transform::from_row(
            sc * self.cos_a,
            sc * self.sin_a,
            -sc * self.sin_a,
            sc * self.cos_a,
            self.origin.0,
            self.origin.1,
        );
        local_xf.post_concat(viewport_xf)
    }

    #[inline]
    fn map_pt(self, lx: f32, ly: f32) -> (f32, f32) {
        let sx = lx * self.scale;
        let sy = ly * self.scale;
        (
            self.origin.0 + sx * self.cos_a - sy * self.sin_a,
            self.origin.1 + sx * self.sin_a + sy * self.cos_a,
        )
    }

    #[inline]
    fn unmap_pt(self, dx: f32, dy: f32) -> (f32, f32) {
        let ox = dx - self.origin.0;
        let oy = dy - self.origin.1;
        let inv_s = 1.0 / self.scale.max(0.1);
        (
            (ox * self.cos_a + oy * self.sin_a) * inv_s,
            (-ox * self.sin_a + oy * self.cos_a) * inv_s,
        )
    }
}

#[inline]
fn hex_to_rgba(raw: &str, fallback: Rgba) -> Rgba {
    match parse_hex_rgb_u8(raw) {
        Some([r, g, b]) => [r, g, b, 0xFF],
        None => fallback,
    }
}

#[inline]
fn safe_analytic_pt(pt: (f32, f32), radius: f32) -> (f32, f32) {
    let min_x = (9.5 + radius).min(150.0);
    let max_x = (CANONICAL_LOGICAL_WIDTH - 9.5 - radius).max(165.0);
    (pt.0.clamp(min_x, max_x), pt.1.clamp(2.0, 322.0))
}

#[inline]
fn emit_safe_capsule(
    emit: &mut impl FnMut(AnalyticPrimitive),
    frame: LocalFrame2d,
    a: (f32, f32),
    b: (f32, f32),
    local_radius: f32,
) {
    let r = (local_radius * frame.scale).clamp(1.0, 28.0);
    let da = safe_analytic_pt(frame.map_pt(a.0, a.1), r);
    let db = safe_analytic_pt(frame.map_pt(b.0, b.1), r);
    emit(AnalyticPrimitive::Capsule {
        a: da,
        b: db,
        radius: r,
    });
}

#[inline]
fn emit_safe_triangle(
    emit: &mut impl FnMut(AnalyticPrimitive),
    frame: LocalFrame2d,
    pts: [(f32, f32); 3],
) {
    emit(AnalyticPrimitive::Triangle {
        pts: [
            safe_analytic_pt(frame.map_pt(pts[0].0, pts[0].1), 1.5),
            safe_analytic_pt(frame.map_pt(pts[1].0, pts[1].1), 1.5),
            safe_analytic_pt(frame.map_pt(pts[2].0, pts[2].1), 1.5),
        ],
    });
}

#[inline]
fn headset_frame_2d(layout: &SceneLayout, wardrobe: &WardrobeState) -> LocalFrame2d {
    let ht = wardrobe.headset_transform();
    let base = layout.head_pt(layout.parallax.0 * 0.25 + ht.x * 32.0, -ht.y * 32.0);
    LocalFrame2d::new(base, layout.pose.head_tilt, ht.scale)
}

#[inline]
fn head_top_frame_2d(layout: &SceneLayout, wardrobe: &WardrobeState) -> LocalFrame2d {
    let ht = wardrobe.slot_transform(WardrobeSlot::HeadTop);
    let breath_bob = -layout.pose.breath_wave * 0.8;
    let base = layout.head_pt(
        layout.parallax.0 * 0.25 + ht.x * 34.0,
        -22.5 + breath_bob - ht.y * 34.0,
    );
    LocalFrame2d::new(base, layout.pose.head_tilt, ht.scale)
}

#[inline]
fn face_frame_2d(layout: &SceneLayout, wardrobe: &WardrobeState) -> LocalFrame2d {
    let ft = wardrobe.slot_transform(WardrobeSlot::Face);
    let base = layout.face_pt(ft.x * 30.0, 1.2 - ft.y * 28.0);
    LocalFrame2d::new(base, layout.pose.head_tilt, ft.scale)
}

#[inline]
fn neck_frame_2d(layout: &SceneLayout, wardrobe: &WardrobeState) -> (LocalFrame2d, f32) {
    let nl = layout.left_pts[3];
    let nr = layout.right_pts[3];
    let dx = nr.0 - nl.0;
    let dy = nr.1 - nl.1;
    let neck_hw = (dx.hypot(dy) * 0.5).clamp(30.0, 48.0);
    let base_angle =
        dy.atan2(dx.max(1.0)) + layout.pose.tag_swing_angle * 0.14 + layout.pose.typing_sway * 0.03;
    let nt = wardrobe.slot_transform(WardrobeSlot::Neck);
    let (sin_n, cos_n) = base_angle.sin_cos();
    let ox = nt.x * 26.0;
    let oy = -nt.y * 24.0;
    let origin = (
        (nl.0 + nr.0) * 0.5 + ox * cos_n - oy * sin_n,
        (nl.1 + nr.1) * 0.5 + 3.2 + ox * sin_n + oy * cos_n,
    );
    (LocalFrame2d::new(origin, base_angle, nt.scale), neck_hw)
}

fn emit_wardrobe_2d_analytic(
    emit: &mut impl FnMut(AnalyticPrimitive),
    layout: &SceneLayout,
    wardrobe: &WardrobeState,
) {
    if !wardrobe.has_any_equipped() {
        return;
    }

    let ws = layout.width_scale;
    let pose = &layout.pose;
    let subtle_sway = -pose.typing_sway * 0.032 - pose.scruff_swing.clamp(-1.5, 1.5) * 0.025;

    if wardrobe.headset_enabled() {
        let hf = headset_frame_2d(layout, wardrobe);
        let cx = 44.2 * ws;
        emit_safe_capsule(emit, hf, (-cx, 0.0), (-36.0 * ws, -20.5), 6.2);
        emit_safe_capsule(emit, hf, (-36.0 * ws, -20.5), (0.0, -32.0), 6.4);
        emit_safe_capsule(emit, hf, (0.0, -32.0), (36.0 * ws, -20.5), 6.4);
        emit_safe_capsule(emit, hf, (36.0 * ws, -20.5), (cx, 0.0), 6.2);
        for sign in [-1.0_f32, 1.0] {
            emit_safe_capsule(emit, hf, (sign * cx, -10.5), (sign * cx, 13.5), 8.2);
        }
        emit_safe_capsule(emit, hf, (-42.0 * ws, 11.5), (-20.0, 19.5), 5.0);
    }

    if let Some(head_id) = wardrobe.equipped_slot(WardrobeSlot::HeadTop) {
        let crown_f = head_top_frame_2d(layout, wardrobe);
        if builtin_accessory_meta(head_id).is_some_and(|m| m.slot == WardrobeSlot::HeadTop) {
            match head_id {
                "witch-hat" => {
                    let f = crown_f.child(0.0, 0.0, -0.08 + subtle_sway);
                    emit_safe_capsule(emit, f, (-32.0, 2.0), (32.0, 2.0), 9.5);
                    emit_safe_triangle(emit, f, [(-22.0, 2.0), (11.5, -43.0), (22.0, 2.0)]);
                    emit_safe_capsule(emit, f, (-3.0, -18.0), (11.5, -42.0), 6.8);
                }
                "beret" => {
                    let f = crown_f.child(4.5, -2.0, 0.15 + subtle_sway);
                    emit_safe_capsule(emit, f, (-19.0, 0.0), (19.0, 0.0), 14.5);
                    emit_safe_capsule(emit, f, (0.0, -12.0), (3.0, -20.0), 4.2);
                }
                "sprout" => {
                    let sway_ang = (pose.elapsed_secs * 3.12).sin() * 0.095
                        - pose.head_tilt * 0.28
                        - pose.typing_sway * 0.20;
                    let f = crown_f.child(0.0, 0.0, sway_ang);
                    emit_safe_capsule(emit, f, (0.0, 3.0), (0.0, -19.0), 4.2);
                    emit_safe_capsule(emit, f, (-15.5, -19.5), (15.5, -19.5), 7.8);
                }
                "halo" => {
                    let hover_y = -20.5 + (pose.elapsed_secs * 2.6).sin() * 2.8;
                    let f = crown_f.child(0.0, hover_y, -pose.head_tilt * 0.15);
                    emit_safe_capsule(emit, f, (-18.5, 0.0), (18.5, 0.0), 8.6);
                }
                "straw-hat" => {
                    let f = crown_f.child(0.0, 0.0, -0.04 + subtle_sway);
                    emit_safe_capsule(emit, f, (-33.5, 2.5), (33.5, 2.5), 9.8);
                    emit_safe_capsule(emit, f, (-12.5, -9.0), (12.5, -9.0), 13.5);
                }
                "fish-clip" => {
                    let f = crown_f.child(22.5 * ws, 3.5, 0.36 + subtle_sway);
                    emit_safe_capsule(emit, f, (-9.0, 0.0), (16.5, 0.0), 9.2);
                }
                "chef-hat" => {
                    let f = crown_f.child(0.0, -1.5, 0.03 + subtle_sway);
                    emit_safe_capsule(emit, f, (-14.0, -5.0), (14.0, -5.0), 9.5);
                    emit_safe_capsule(emit, f, (-13.5, -16.5), (13.5, -16.5), 13.2);
                    emit_safe_capsule(emit, f, (0.0, -21.0), (0.0, -21.0), 15.2);
                }
                "bucket-hat" => {
                    let f = crown_f.child(0.0, 1.5, -0.05 + subtle_sway);
                    emit_safe_capsule(emit, f, (-30.0, 6.0), (30.0, 6.0), 7.8);
                    emit_safe_capsule(emit, f, (-19.0, -8.0), (19.0, -8.0), 10.2);
                }
                _ => {}
            }
        } else {
            emit_safe_capsule(emit, crown_f, (-18.0, -16.0), (18.0, -16.0), 18.5);
        }
    }

    if let Some(face_id) = wardrobe.equipped_slot(WardrobeSlot::Face) {
        let ff = face_frame_2d(layout, wardrobe);
        if builtin_accessory_meta(face_id).is_some_and(|m| m.slot == WardrobeSlot::Face) {
            let eye_x = 0.37 * 45.0 * ws;
            match face_id {
                "pixel-shades" => {
                    emit_safe_capsule(emit, ff, (-34.0 * ws, -2.0), (34.0 * ws, -2.0), 10.8);
                }
                "round-glasses" => {
                    emit_safe_capsule(emit, ff, (-eye_x, 0.0), (eye_x, 0.0), 14.2);
                    emit_safe_capsule(emit, ff, (-40.0 * ws, -1.0), (40.0 * ws, -1.0), 3.6);
                }
                "heart-blush" => {
                    for sign in [-1.0_f32, 1.0] {
                        emit_safe_capsule(
                            emit,
                            ff,
                            (sign * 26.5 * ws, 10.8),
                            (sign * 33.0 * ws, 6.0),
                            8.2,
                        );
                    }
                }
                _ => {}
            }
        } else {
            emit_safe_capsule(emit, ff, (-22.0 * ws, 0.0), (22.0 * ws, 0.0), 15.0);
        }
    }

    if let Some(neck_id) = wardrobe.equipped_slot(WardrobeSlot::Neck) {
        let (nf, neck_hw) = neck_frame_2d(layout, wardrobe);
        if neck_id == "red-bowtie" {
            let strap_x = (neck_hw - 5.0) / nf.scale.max(0.75);
            emit_safe_capsule(emit, nf, (-strap_x, -1.0), (strap_x, -1.0), 5.6);
            emit_safe_capsule(emit, nf, (-13.5, 1.8), (13.5, 1.8), 9.6);
        } else if builtin_accessory_meta(neck_id).is_none() {
            emit_safe_capsule(emit, nf, (-16.0, 1.8), (16.0, 1.8), 14.5);
        }
    }
}

fn point_in_head_wardrobe_2d(
    layout: &SceneLayout,
    wardrobe: &WardrobeState,
    dx: f32,
    dy: f32,
) -> bool {
    let ws = layout.width_scale;
    if wardrobe.headset_enabled() {
        let hf = headset_frame_2d(layout, wardrobe);
        let p = hf.unmap_pt(dx, dy);
        let cx = 44.2 * ws;
        for sign in [-1.0_f32, 1.0] {
            if dist_sq_to_segment(p, (sign * cx, -11.0), (sign * cx, 14.0)) <= 8.5 * 8.5 {
                return true;
            }
        }
        if dist_sq_to_segment(p, (-36.0 * ws, -20.5), (0.0, -32.0)) <= 7.0 * 7.0
            || dist_sq_to_segment(p, (0.0, -32.0), (36.0 * ws, -20.5)) <= 7.0 * 7.0
        {
            return true;
        }
    }

    if let Some(head_id) = wardrobe.equipped_slot(WardrobeSlot::HeadTop) {
        let subtle_sway =
            -layout.pose.typing_sway * 0.032 - layout.pose.scruff_swing.clamp(-1.5, 1.5) * 0.025;
        let crown_f = head_top_frame_2d(layout, wardrobe);
        let hit =
            if builtin_accessory_meta(head_id).is_some_and(|m| m.slot == WardrobeSlot::HeadTop) {
                match head_id {
                    "witch-hat" => {
                        let p = crown_f
                            .child(0.0, 0.0, -0.08 + subtle_sway)
                            .unmap_pt(dx, dy);
                        point_in_triangle(p, [(-24.0, 3.0), (11.5, -43.0), (24.0, 3.0)])
                            || dist_sq_to_segment(p, (-32.0, 2.0), (32.0, 2.0)) <= 9.0 * 9.0
                    }
                    "beret" => {
                        let p = crown_f
                            .child(4.5, -2.0, 0.15 + subtle_sway)
                            .unmap_pt(dx, dy);
                        (p.0 / 32.0).powi(2) + (p.1 / 14.5).powi(2) <= 1.0
                    }
                    "sprout" => {
                        let sway_ang = (layout.pose.elapsed_secs * 3.12).sin() * 0.095
                            - layout.pose.head_tilt * 0.28
                            - layout.pose.typing_sway * 0.20;
                        let p = crown_f.child(0.0, 0.0, sway_ang).unmap_pt(dx, dy);
                        dist_sq_to_segment(p, (0.0, 3.0), (0.0, -19.0)) <= 5.0 * 5.0
                            || dist_sq_to_segment(p, (-16.0, -19.5), (16.0, -19.5)) <= 7.5 * 7.5
                    }
                    "halo" => {
                        let hover_y = -20.5 + (layout.pose.elapsed_secs * 2.6).sin() * 2.8;
                        let p = crown_f
                            .child(0.0, hover_y, -layout.pose.head_tilt * 0.15)
                            .unmap_pt(dx, dy);
                        (p.0 / 25.5).powi(2) + (p.1 / 8.8).powi(2) <= 1.0
                    }
                    "straw-hat" => {
                        let p = crown_f
                            .child(0.0, 0.0, -0.04 + subtle_sway)
                            .unmap_pt(dx, dy);
                        (p.0 / 42.0).powi(2) + ((p.1 - 2.5) / 9.5).powi(2) <= 1.0
                            || (p.0 / 22.5).powi(2) + ((p.1 + 3.0) / 19.5).powi(2) <= 1.0
                    }
                    "fish-clip" => {
                        let p = crown_f
                            .child(22.5 * ws, 3.5, 0.36 + subtle_sway)
                            .unmap_pt(dx, dy);
                        dist_sq_to_segment(p, (-9.0, 0.0), (17.0, 0.0)) <= 8.8 * 8.8
                    }
                    "chef-hat" => {
                        let p = crown_f
                            .child(0.0, -1.5, 0.03 + subtle_sway)
                            .unmap_pt(dx, dy);
                        dist_sq_to_segment(p, (-13.5, -16.5), (13.5, -16.5)) <= 13.0 * 13.0
                            || dist_sq_to_segment(p, (-14.0, -5.0), (14.0, -5.0)) <= 9.5 * 9.5
                            || (p.0 * p.0 + (p.1 + 21.0).powi(2)) <= 15.0 * 15.0
                    }
                    "bucket-hat" => {
                        let p = crown_f
                            .child(0.0, 1.5, -0.05 + subtle_sway)
                            .unmap_pt(dx, dy);
                        p.0.abs() <= 37.0 && (-17.5..=11.0).contains(&p.1)
                    }
                    _ => false,
                }
            } else {
                let p = crown_f.unmap_pt(dx, dy);
                dist_sq_to_segment(p, (-18.0, -16.0), (18.0, -16.0)) <= 18.0 * 18.0
            };
        if hit {
            return true;
        }
    }

    if let Some(face_id) = wardrobe.equipped_slot(WardrobeSlot::Face) {
        let p = face_frame_2d(layout, wardrobe).unmap_pt(dx, dy);
        let hit = if builtin_accessory_meta(face_id).is_some_and(|m| m.slot == WardrobeSlot::Face) {
            match face_id {
                "pixel-shades" => p.0.abs() <= 36.0 * ws && (-11.0..=8.0).contains(&p.1),
                "round-glasses" => {
                    let eye_x = 0.37 * 45.0 * ws;
                    dist_sq_to_segment(p, (-eye_x, 0.0), (eye_x, 0.0)) <= 14.0 * 14.0
                }
                "heart-blush" => {
                    dist_sq_to_segment(p, (-27.0 * ws, 11.0), (-33.0 * ws, 6.0)) <= 8.0 * 8.0
                        || dist_sq_to_segment(p, (27.0 * ws, 11.0), (33.0 * ws, 6.0)) <= 8.0 * 8.0
                }
                _ => false,
            }
        } else {
            dist_sq_to_segment(p, (-22.0 * ws, 0.0), (22.0 * ws, 0.0)) <= 15.0 * 15.0
        };
        if hit {
            return true;
        }
    }

    false
}

fn point_in_neck_wardrobe_2d(
    layout: &SceneLayout,
    wardrobe: &WardrobeState,
    dx: f32,
    dy: f32,
) -> bool {
    if let Some(neck_id) = wardrobe.equipped_slot(WardrobeSlot::Neck) {
        let (nf, _) = neck_frame_2d(layout, wardrobe);
        let p = nf.unmap_pt(dx, dy);
        if neck_id == "red-bowtie" {
            return dist_sq_to_segment(p, (-14.0, 1.8), (14.0, 1.8)) <= 9.5 * 9.5;
        } else if builtin_accessory_meta(neck_id).is_none() {
            return dist_sq_to_segment(p, (-16.0, 1.8), (16.0, 1.8)) <= 14.5 * 14.5;
        }
    }
    false
}

fn draw_cached_sticker_2d(
    pixmap: &mut Pixmap,
    slot_frame: LocalFrame2d,
    asset: &CachedSticker2dAsset,
    anchor_local: (f32, f32),
    base_design_height: f32,
    elapsed_secs: f32,
    viewport_xf: Transform,
) {
    let pw = asset.pixmap.width();
    let ph = asset.pixmap.height();
    if pw == 0 || ph == 0 {
        return;
    }
    let (anim_dy, anim_rot) = evaluate_sidecar_anim_2d(asset.anim, elapsed_secs);
    let child = slot_frame.child(anchor_local.0, anchor_local.1 + anim_dy, anim_rot);
    let draw_h = (base_design_height * asset.scale_mult).max(2.0);
    let px_scale = draw_h / (ph as f32);
    let draw_w = (pw as f32) * px_scale;
    let img_local_xf =
        Transform::from_row(px_scale, 0.0, 0.0, px_scale, -draw_w * 0.5, -draw_h * 0.5);
    let final_xf = img_local_xf.post_concat(child.skia_transform(viewport_xf));

    let paint = PixmapPaint {
        opacity: 1.0,
        blend_mode: BlendMode::SourceOver,
        quality: FilterQuality::Bilinear,
    };
    pixmap.draw_pixmap(0, 0, asset.pixmap.as_ref(), &paint, final_xf, None);
}

/// Draw all equipped built-in 2D/3D **Wardrobe Loadout** items (`neck`, `headset`, `face`, `headTop`)
/// plus local `mode: "sticker_2d"` sidecars onto `pixmap`, honoring slot colors, clamped `(x, y, scale)`
/// transforms, `sticker.scale`, optional `anim`, and live [`CatPose`] kinematics.
fn draw_wardrobe_2d(
    pixmap: &mut Pixmap,
    layout: &SceneLayout,
    wardrobe: &WardrobeState,
    profile_dir: Option<&std::path::Path>,
    mut sticker_cache: Option<&mut Sticker2dCache>,
    viewport_xf: Transform,
) {
    if let Some(cache) = sticker_cache.as_deref_mut() {
        cache.evict_stale(wardrobe);
    }
    if !wardrobe.has_any_equipped() {
        return;
    }

    // 1. Neckwear (`red-bowtie` or `sticker_2d`)
    if let Some(neck_id) = wardrobe.equipped_slot(WardrobeSlot::Neck) {
        if neck_id == "red-bowtie" {
            let (col_hex, acc_hex) = wardrobe.effective_slot_colors(WardrobeSlot::Neck);
            let col = hex_to_rgba(&col_hex, [0xD9, 0x3B, 0x48, 0xFF]);
            let acc = hex_to_rgba(&acc_hex, [0xF5, 0xC8, 0x42, 0xFF]);
            let (nf, neck_hw) = neck_frame_2d(layout, wardrobe);
            draw_red_bowtie_2d(pixmap, nf, neck_hw, col, acc, viewport_xf);
        } else if builtin_accessory_meta(neck_id).is_none() {
            if let (Some(dir), Some(cache)) = (profile_dir, sticker_cache.as_deref_mut()) {
                if let Some(asset) = cache.resolve_slot(dir, wardrobe, WardrobeSlot::Neck) {
                    let (nf, _) = neck_frame_2d(layout, wardrobe);
                    draw_cached_sticker_2d(
                        pixmap,
                        nf,
                        asset,
                        (asset.offset_x * 38.0, 1.8 - asset.offset_y * 38.0),
                        36.0,
                        layout.pose.elapsed_secs,
                        viewport_xf,
                    );
                }
            }
        }
    }

    // 2. Neon Gaming Headset (`headset: true`)
    if wardrobe.headset_enabled() {
        let hf = headset_frame_2d(layout, wardrobe);
        draw_headset_2d(
            pixmap,
            hf,
            layout.width_scale,
            layout.pose.elapsed_secs,
            viewport_xf,
        );
    }

    // 3. Facewear (`pixel-shades`, `round-glasses`, `heart-blush`, or `sticker_2d`)
    if let Some(face_id) = wardrobe.equipped_slot(WardrobeSlot::Face) {
        if builtin_accessory_meta(face_id).is_some_and(|m| m.slot == WardrobeSlot::Face) {
            let (col_hex, acc_hex) = wardrobe.effective_slot_colors(WardrobeSlot::Face);
            let ff = face_frame_2d(layout, wardrobe);
            draw_face_accessory_2d(
                pixmap,
                ff,
                face_id,
                &col_hex,
                &acc_hex,
                layout.width_scale,
                viewport_xf,
            );
        } else if let (Some(dir), Some(cache)) = (profile_dir, sticker_cache.as_deref_mut()) {
            if let Some(asset) = cache.resolve_slot(dir, wardrobe, WardrobeSlot::Face) {
                let ff = face_frame_2d(layout, wardrobe);
                draw_cached_sticker_2d(
                    pixmap,
                    ff,
                    asset,
                    (asset.offset_x * 38.0, -asset.offset_y * 38.0),
                    32.0,
                    layout.pose.elapsed_secs,
                    viewport_xf,
                );
            }
        }
    }

    // 4. HeadTop Hats & Clips (`witch-hat`, `beret`, `sprout`, `halo`, `straw-hat`, `fish-clip`, `chef-hat`, `bucket-hat`, or `sticker_2d`)
    if let Some(head_id) = wardrobe.equipped_slot(WardrobeSlot::HeadTop) {
        if builtin_accessory_meta(head_id).is_some_and(|m| m.slot == WardrobeSlot::HeadTop) {
            let (col_hex, acc_hex) = wardrobe.effective_slot_colors(WardrobeSlot::HeadTop);
            let col = hex_to_rgba(&col_hex, [0x2D, 0x21, 0x4A, 0xFF]);
            let acc = hex_to_rgba(&acc_hex, [0xF5, 0xC8, 0x42, 0xFF]);
            let crown_f = head_top_frame_2d(layout, wardrobe);
            draw_head_top_accessory_2d(pixmap, crown_f, head_id, col, acc, layout, viewport_xf);
        } else if let (Some(dir), Some(cache)) = (profile_dir, sticker_cache) {
            if let Some(asset) = cache.resolve_slot(dir, wardrobe, WardrobeSlot::HeadTop) {
                let crown_f = head_top_frame_2d(layout, wardrobe);
                draw_cached_sticker_2d(
                    pixmap,
                    crown_f,
                    asset,
                    (asset.offset_x * 40.0, -16.0 - asset.offset_y * 40.0),
                    46.0,
                    layout.pose.elapsed_secs,
                    viewport_xf,
                );
            }
        }
    }
}

fn draw_red_bowtie_2d(
    pixmap: &mut Pixmap,
    nf: LocalFrame2d,
    neck_hw: f32,
    col: Rgba,
    acc: Rgba,
    viewport_xf: Transform,
) {
    let xf = nf.skia_transform(viewport_xf);
    let edge_x = ((neck_hw - 4.2) / nf.scale.max(0.75)).clamp(20.0, 44.0);
    let dark_edge = with_alpha(darken_rgba(col, 48), 225);
    let turn_ctrl_x = (layout_turn_from_angle(nf.sin_a) * 4.0).clamp(-7.5, 7.5);

    // Snug curved velvet neck band
    let mut strap = PathBuilder::new();
    strap.move_to(-edge_x, -3.2);
    strap.quad_to(turn_ctrl_x, 5.2, edge_x, -3.2);
    if let Some(p) = strap.finish() {
        stroke_path(pixmap, &p, dark_edge, 4.8, LineCap::Round, xf, None);
        stroke_path(pixmap, &p, col, 3.2, LineCap::Round, xf, None);
    }

    // Soft chest drop shadow behind twin velvet wings
    fill_ellipse(pixmap, 0.0, 3.6, 15.5, 6.2, [0x0A, 0x0C, 0x14, 0x36], xf);

    // Twin lower ribbon tails
    for sign in [-1.0_f32, 1.0] {
        let mut tail = PathBuilder::new();
        tail.move_to(0.0, 1.8);
        tail.line_to(sign * 8.2, 10.6);
        tail.line_to(sign * 3.0, 11.4);
        tail.close();
        if let Some(tp) = tail.finish() {
            fill_path(pixmap, &tp, darken_rgba(col, 18), xf, None);
            stroke_path(pixmap, &tp, dark_edge, 1.15, LineCap::Round, xf, None);
        }
    }

    // Sculpted left & right bow wings + inner pleat creases
    let highlight = with_alpha(lighten_rgba(col, 40), 150);
    for sign in [-1.0_f32, 1.0] {
        let mut wing = PathBuilder::new();
        wing.move_to(0.0, 1.8);
        wing.cubic_to(sign * 6.5, -5.8, sign * 14.8, -7.2, sign * 16.0, -2.4);
        wing.quad_to(sign * 17.2, 1.8, sign * 15.8, 6.2);
        wing.cubic_to(sign * 14.4, 9.6, sign * 6.5, 7.6, 0.0, 1.8);
        wing.close();
        if let Some(wp) = wing.finish() {
            fill_path(pixmap, &wp, col, xf, None);
            stroke_path(pixmap, &wp, dark_edge, 1.35, LineCap::Round, xf, None);
        }
        draw_line(
            pixmap,
            (sign * 3.2, 1.8),
            (sign * 11.2, 0.2),
            highlight,
            1.1,
            xf,
        );
    }

    // Metallic / accent center knot + specular glint
    let acc_rim = with_alpha(darken_rgba(acc, 52), 235);
    fill_and_stroke_circle(pixmap, 0.0, 1.8, 4.3, acc, acc_rim, 1.2, xf);
    fill_circle(
        pixmap,
        -1.2,
        0.6,
        1.25,
        with_alpha(lighten_rgba(acc, 60), 215),
        xf,
    );
}

#[inline]
fn layout_turn_from_angle(sin_a: f32) -> f32 {
    sin_a.clamp(-0.5, 0.5)
}

fn draw_headset_2d(
    pixmap: &mut Pixmap,
    hf: LocalFrame2d,
    width_scale: f32,
    elapsed_secs: f32,
    viewport_xf: Transform,
) {
    let xf = hf.skia_transform(viewport_xf);
    let cx = 44.2 * width_scale;
    let pulse = 0.5 + 0.5 * (elapsed_secs * 3.0).sin();
    let led_col = blend_rgba([0xB9, 0xE6, 0x2E, 0xFF], [0x52, 0xF7, 0xD4, 0xFF], pulse);

    // 1. Over-crown headband arch + soft inner cushion highlight
    let mut arch = PathBuilder::new();
    arch.move_to(-cx, -2.0);
    arch.cubic_to(-cx * 0.96, -24.5, -18.5, -34.0, 0.0, -34.0);
    arch.cubic_to(18.5, -34.0, cx * 0.96, -24.5, cx, -2.0);
    if let Some(ap) = arch.finish() {
        stroke_path(
            pixmap,
            &ap,
            [0x17, 0x1B, 0x26, 0xF5],
            7.4,
            LineCap::Round,
            xf,
            None,
        );
        stroke_path(
            pixmap,
            &ap,
            [0x32, 0x3A, 0x4C, 0xFF],
            5.4,
            LineCap::Round,
            xf,
            None,
        );
    }

    let mut cushion = PathBuilder::new();
    cushion.move_to(-22.0 * width_scale, -28.0);
    cushion.quad_to(0.0, -33.2, 22.0 * width_scale, -28.0);
    if let Some(cp) = cushion.finish() {
        stroke_path(
            pixmap,
            &cp,
            [0x6A, 0x77, 0x91, 0xD8],
            1.8,
            LineCap::Round,
            xf,
            None,
        );
    }

    // 2. Curved flexible microphone boom on viewer-left + glowing cyan tip LED
    let mut boom = PathBuilder::new();
    boom.move_to(-cx + 1.5, 11.5);
    boom.quad_to(-cx + 6.5, 22.8, -20.5, 19.6);
    if let Some(bp) = boom.finish() {
        stroke_path(
            pixmap,
            &bp,
            [0x22, 0x27, 0x36, 0xFF],
            2.5,
            LineCap::Round,
            xf,
            None,
        );
    }
    fill_and_stroke_circle(
        pixmap,
        -19.6,
        19.5,
        2.6,
        [0x52, 0xF7, 0xD4, 0xFF],
        [0x14, 0x18, 0x22, 0xEA],
        0.95,
        xf,
    );

    // 3. Left & right sculpted ear cups with metallic yokes & breathing neon LED rings
    for sign in [-1.0_f32, 1.0] {
        let ex = sign * cx;
        draw_line(
            pixmap,
            (ex - sign * 0.8, -15.5),
            (ex, -10.5),
            [0xAE, 0xBA, 0xCF, 0xFF],
            2.4,
            xf,
        );
        fill_and_stroke_rounded_rect(
            pixmap,
            DesignRect::new(ex - 6.2, -12.5, 12.4, 27.6),
            5.4,
            [0x26, 0x2C, 0x3A, 0xFF],
            [0x12, 0x15, 0x1E, 0xF5],
            1.45,
            xf,
        );
        stroke_rounded_rect(
            pixmap,
            DesignRect::new(ex - 3.6, -8.2, 7.2, 19.0),
            3.4,
            led_col,
            1.85,
            xf,
        );
    }
}

fn draw_face_accessory_2d(
    pixmap: &mut Pixmap,
    ff: LocalFrame2d,
    id: &str,
    col_hex: &str,
    acc_hex: &str,
    width_scale: f32,
    viewport_xf: Transform,
) {
    let xf = ff.skia_transform(viewport_xf);
    let eye_x = 0.37 * 45.0 * width_scale;

    match id {
        "pixel-shades" => {
            let frame_col = hex_to_rgba(col_hex, [0x11, 0x12, 0x18, 0xFF]);
            let glint_col = hex_to_rgba(acc_hex, [0xFF, 0xFF, 0xFF, 0xFF]);
            let rim_col = with_alpha(lighten_rgba(frame_col, 62), 160);

            // Side temple arms + crisp pixel brow bar
            let brow_w = 68.0 * width_scale;
            fill_and_stroke_rounded_rect(
                pixmap,
                DesignRect::new(-brow_w * 0.5, -10.8, brow_w, 5.4),
                0.8,
                frame_col,
                rim_col,
                1.05,
                xf,
            );
            for sign in [-1.0_f32, 1.0] {
                draw_line(
                    pixmap,
                    (sign * brow_w * 0.5, -8.2),
                    (sign * 41.0 * width_scale, -5.8),
                    frame_col,
                    2.8,
                    xf,
                );
                let cx = sign * eye_x;
                for (w, y, h) in [(25.6, -5.6, 5.6), (20.4, -0.2, 5.0), (14.4, 4.6, 4.2)] {
                    fill_rounded_rect(
                        pixmap,
                        DesignRect::new(cx - w * 0.5, y, w, h),
                        0.4,
                        frame_col,
                        xf,
                    );
                }
                // Stepped diagonal Deal-With-It pixel glints
                fill_rounded_rect(
                    pixmap,
                    DesignRect::new(cx - 8.8, -5.2, 4.4, 3.8),
                    0.2,
                    glint_col,
                    xf,
                );
                fill_rounded_rect(
                    pixmap,
                    DesignRect::new(cx - 4.4, -1.2, 4.4, 3.8),
                    0.2,
                    glint_col,
                    xf,
                );
            }
        }
        "round-glasses" => {
            let rim_col = hex_to_rgba(col_hex, [0xE6, 0xBE, 0x5A, 0xFF]);
            let lens_rgb = hex_to_rgba(acc_hex, [0x9F, 0xDC, 0xFF, 0xFF]);
            let lens_fill = with_alpha(lens_rgb, 52);
            let lens_r = 12.4;

            for sign in [-1.0_f32, 1.0] {
                let cx = sign * eye_x;
                // Temple stem to outer head contour
                draw_line(
                    pixmap,
                    (cx + sign * lens_r, -1.2),
                    (sign * 41.2 * width_scale, -3.2),
                    darken_rgba(rim_col, 24),
                    1.65,
                    xf,
                );
                fill_circle(pixmap, cx, 0.0, lens_r - 0.5, lens_fill, xf);
                // Diagonal soft glass specular streak
                draw_line(
                    pixmap,
                    (cx - 5.2, -5.4),
                    (cx - 1.2, -1.4),
                    [0xFF, 0xFF, 0xFF, 0x92],
                    1.8,
                    xf,
                );
                stroke_circle(pixmap, cx, 0.0, lens_r, rim_col, 2.05, xf);
            }

            // Arched wire nose bridge
            let mut bridge = PathBuilder::new();
            let bx = (eye_x - lens_r).max(2.2);
            bridge.move_to(-bx, -0.8);
            bridge.quad_to(0.0, -4.8, bx, -0.8);
            if let Some(bp) = bridge.finish() {
                stroke_path(pixmap, &bp, rim_col, 1.95, LineCap::Round, xf, None);
            }
        }
        "heart-blush" => {
            let heart_col = hex_to_rgba(col_hex, [0xFF, 0x7F, 0xA8, 0xFF]);
            let star_col = hex_to_rgba(acc_hex, [0xFF, 0xE2, 0x7A, 0xFF]);

            for sign in [-1.0_f32, 1.0] {
                let hx = sign * 26.8 * width_scale;
                let hy = 11.2;
                fill_radial_ellipse(
                    pixmap,
                    hx,
                    hy + 0.6,
                    8.4,
                    5.4,
                    with_alpha(heart_col, 110),
                    with_alpha(heart_col, 0),
                    xf,
                );
                draw_mini_heart(pixmap, hx, hy, 4.6, with_alpha(heart_col, 236), xf);
                draw_mini_heart(
                    pixmap,
                    hx - 0.8,
                    hy - 0.8,
                    1.6,
                    with_alpha(lighten_rgba(heart_col, 65), 185),
                    xf,
                );
                draw_four_point_star_2d(pixmap, sign * 33.4 * width_scale, 5.8, 3.2, star_col, xf);
            }
        }
        _ => {}
    }
}

fn draw_four_point_star_2d(
    pixmap: &mut Pixmap,
    cx: f32,
    cy: f32,
    r: f32,
    rgba: Rgba,
    xf: Transform,
) {
    let inner = r * 0.36;
    let mut pb = PathBuilder::new();
    pb.move_to(cx, cy - r);
    pb.line_to(cx + inner, cy - inner);
    pb.line_to(cx + r, cy);
    pb.line_to(cx + inner, cy + inner);
    pb.line_to(cx, cy + r);
    pb.line_to(cx - inner, cy + inner);
    pb.line_to(cx - r, cy);
    pb.line_to(cx - inner, cy - inner);
    pb.close();
    if let Some(p) = pb.finish() {
        fill_path(pixmap, &p, rgba, xf, None);
    }
}

fn draw_head_top_accessory_2d(
    pixmap: &mut Pixmap,
    crown_f: LocalFrame2d,
    id: &str,
    col: Rgba,
    acc: Rgba,
    layout: &SceneLayout,
    viewport_xf: Transform,
) {
    let pose = &layout.pose;
    let subtle_sway = -pose.typing_sway * 0.032 - pose.scruff_swing.clamp(-1.5, 1.5) * 0.025;
    let outline = with_alpha(darken_rgba(col, 52), 215);

    match id {
        "witch-hat" => {
            let xf = crown_f
                .child(0.0, 0.0, -0.08 + subtle_sway)
                .skia_transform(viewport_xf);
            // Wide oval brim + subtle crown shadow
            fill_ellipse(pixmap, 0.0, 4.0, 35.0, 6.8, [0x0A, 0x0C, 0x14, 0x38], xf);
            fill_and_stroke_ellipse(pixmap, 0.0, 2.0, 38.5, 8.2, col, outline, 1.45, xf);

            // Whimsical bent wizard cone
            let mut cone = PathBuilder::new();
            cone.move_to(-20.0, 0.8);
            cone.quad_to(-6.0, -28.0, 11.5, -42.5);
            cone.quad_to(16.0, -21.5, 20.0, 0.8);
            cone.quad_to(0.0, 4.2, -20.0, 0.8);
            cone.close();
            if let Some(cp) = cone.finish() {
                fill_path(pixmap, &cp, col, xf, None);
                stroke_path(pixmap, &cp, outline, 1.45, LineCap::Round, xf, None);
            }

            // Star ribbon band + golden front buckle + tip star charm
            let mut band = PathBuilder::new();
            band.move_to(-18.6, -5.6);
            band.quad_to(0.0, -2.8, 18.6, -5.6);
            band.line_to(19.6, 0.4);
            band.quad_to(0.0, 3.4, -19.6, 0.4);
            band.close();
            if let Some(bp) = band.finish() {
                fill_path(pixmap, &bp, acc, xf, None);
            }
            stroke_rounded_rect(
                pixmap,
                DesignRect::new(-4.8, -6.2, 9.6, 7.2),
                1.4,
                [0xFF, 0xEC, 0x9E, 0xFF],
                1.8,
                xf,
            );
            draw_four_point_star_2d(pixmap, 12.2, -42.5, 3.6, acc, xf);
        }
        "beret" => {
            let xf = crown_f
                .child(4.5, -2.0, 0.15 + subtle_sway)
                .skia_transform(viewport_xf);
            fill_ellipse(pixmap, -1.0, 4.2, 26.0, 7.0, [0x0A, 0x0C, 0x14, 0x32], xf);
            fill_and_stroke_ellipse(pixmap, 0.0, 0.0, 30.5, 13.4, col, outline, 1.45, xf);
            // Soft top sheen & cute beret stem ("小啾啾")
            fill_ellipse(
                pixmap,
                -4.0,
                -4.8,
                16.5,
                5.0,
                with_alpha(lighten_rgba(col, 38), 115),
                xf,
            );
            draw_line(pixmap, (0.0, -12.6), (3.2, -19.2), outline, 4.0, xf);
            draw_line(pixmap, (0.0, -12.6), (3.2, -19.2), col, 2.6, xf);
            // Golden star emblem pin
            draw_four_point_star_2d(pixmap, -13.2, 1.8, 4.0, acc, xf);
        }
        "sprout" => {
            let sway_ang = (pose.elapsed_secs * 3.12).sin() * 0.095
                - pose.head_tilt * 0.28
                - pose.typing_sway * 0.20;
            let sprout_f = crown_f.child(0.0, 0.0, sway_ang);
            let xf = sprout_f.skia_transform(viewport_xf);
            let stem_dark = with_alpha(darken_rgba(col, 55), 230);

            // Organic curved sprout stem
            let mut stem = PathBuilder::new();
            stem.move_to(0.0, 3.0);
            stem.quad_to(2.4, -8.5, 0.0, -18.5);
            if let Some(sp) = stem.finish() {
                stroke_path(pixmap, &sp, stem_dark, 4.2, LineCap::Round, xf, None);
                stroke_path(pixmap, &sp, col, 2.8, LineCap::Round, xf, None);
            }

            // Left leaf (primary) & right leaf (accent)
            for (sign, leaf_col) in [(-1.0_f32, col), (1.0_f32, acc)] {
                let lf = sprout_f
                    .child(sign * 9.5, -18.5, sign * 0.38)
                    .skia_transform(viewport_xf);
                let leaf_edge = with_alpha(darken_rgba(leaf_col, 52), 215);
                fill_and_stroke_ellipse(pixmap, 0.0, 0.0, 9.8, 4.8, leaf_col, leaf_edge, 1.25, lf);
                draw_line(
                    pixmap,
                    (-6.5, 0.0),
                    (6.5, 0.0),
                    with_alpha(lighten_rgba(leaf_col, 52), 165),
                    1.0,
                    lf,
                );
            }
        }
        "halo" => {
            let hover_y = -20.5 + (pose.elapsed_secs * 2.6).sin() * 2.8;
            let xf = crown_f
                .child(0.0, hover_y, -pose.head_tilt * 0.15)
                .skia_transform(viewport_xf);
            // Soft outer halo glow + golden torus ring + bright inner core
            stroke_ellipse(pixmap, 0.0, 0.0, 23.2, 6.6, with_alpha(col, 76), 7.4, xf);
            stroke_ellipse(pixmap, 0.0, 0.0, 22.8, 6.4, col, 4.2, xf);
            stroke_ellipse(pixmap, 0.0, 0.0, 22.8, 6.4, acc, 1.55, xf);
        }
        "straw-hat" => {
            let xf = crown_f
                .child(0.0, 0.0, -0.04 + subtle_sway)
                .skia_transform(viewport_xf);
            let straw_edge = with_alpha(darken_rgba(col, 62), 225);

            fill_ellipse(pixmap, 0.0, 4.6, 37.0, 7.2, [0x0A, 0x0C, 0x14, 0x36], xf);
            fill_and_stroke_ellipse(pixmap, 0.0, 2.5, 41.0, 8.8, col, straw_edge, 1.45, xf);

            // Woven dome crown
            let mut dome = PathBuilder::new();
            dome.move_to(-21.5, 1.0);
            dome.cubic_to(-21.5, -18.5, 21.5, -18.5, 21.5, 1.0);
            dome.quad_to(0.0, 4.2, -21.5, 1.0);
            dome.close();
            if let Some(dp) = dome.finish() {
                fill_path(pixmap, &dp, col, xf, None);
                stroke_path(pixmap, &dp, straw_edge, 1.4, LineCap::Round, xf, None);
            }

            // Ribbon band + cute side ribbon bow
            let mut ribbon = PathBuilder::new();
            ribbon.move_to(-21.2, -3.8);
            ribbon.quad_to(0.0, -1.2, 21.2, -3.8);
            ribbon.line_to(21.5, 1.2);
            ribbon.quad_to(0.0, 3.8, -21.5, 1.2);
            ribbon.close();
            if let Some(rp) = ribbon.finish() {
                fill_path(pixmap, &rp, acc, xf, None);
            }
            fill_circle(pixmap, 18.5, -0.5, 3.4, darken_rgba(acc, 16), xf);
            fill_circle(pixmap, 22.0, 1.2, 2.8, acc, xf);
        }
        "fish-clip" => {
            let xf = crown_f
                .child(22.5 * layout.width_scale, 3.5, 0.36 + subtle_sway)
                .skia_transform(viewport_xf);
            let acc_edge = with_alpha(darken_rgba(acc, 55), 220);

            // Subtle fur shadow + golden hairclip pin bar peeking beneath
            fill_ellipse(pixmap, 2.0, 2.2, 13.5, 5.8, [0x0A, 0x0C, 0x14, 0x34], xf);
            draw_line(pixmap, (-11.0, 2.4), (11.5, 2.4), acc, 2.2, xf);

            // Flared V-tail fin & tiny dorsal fin (`acc`)
            let mut tail = PathBuilder::new();
            tail.move_to(9.2, 0.0);
            tail.line_to(18.2, -6.2);
            tail.line_to(15.6, 0.0);
            tail.line_to(18.2, 6.2);
            tail.close();
            if let Some(tp) = tail.finish() {
                fill_path(pixmap, &tp, acc, xf, None);
                stroke_path(pixmap, &tp, acc_edge, 1.15, LineCap::Round, xf, None);
            }
            fill_and_stroke_ellipse(pixmap, 0.8, -6.2, 4.4, 2.2, acc, acc_edge, 1.0, xf);

            // Plump fish hairclip body (`col`) + sheen + dark glossy eye dot
            fill_and_stroke_ellipse(pixmap, 0.0, 0.0, 11.8, 6.6, col, outline, 1.3, xf);
            fill_ellipse(
                pixmap,
                -1.5,
                -2.6,
                6.8,
                1.8,
                with_alpha(lighten_rgba(col, 55), 145),
                xf,
            );
            fill_circle(pixmap, -5.8, -0.8, 1.75, [0x14, 0x16, 0x1F, 0xFF], xf);
            fill_circle(pixmap, -6.3, -1.3, 0.65, [0xFF, 0xFF, 0xFF, 0xEB], xf);
        }
        "chef-hat" => {
            let xf = crown_f
                .child(0.0, -1.5, 0.03 + subtle_sway)
                .skia_transform(viewport_xf);
            let chef_edge = with_alpha(darken_rgba(acc, 48), 210);

            fill_ellipse(pixmap, 0.0, 3.8, 19.5, 4.6, [0x0A, 0x0C, 0x14, 0x30], xf);
            // Fluffy cloud puffs
            for (px, py, pr) in [
                (-13.2, -15.5, 11.2),
                (13.2, -15.5, 11.2),
                (0.0, -20.5, 14.2),
            ] {
                fill_and_stroke_circle(pixmap, px, py, pr, col, chef_edge, 1.35, xf);
            }
            // Seamless inner puff union fill so cloud domes melt cleanly into headband
            fill_circle(pixmap, -12.4, -15.2, 10.2, col, xf);
            fill_circle(pixmap, 12.4, -15.2, 10.2, col, xf);
            fill_circle(pixmap, 0.0, -19.5, 13.2, col, xf);

            // Crisp cylindrical toque headband + accent lower trim & pleat lines
            fill_and_stroke_rounded_rect(
                pixmap,
                DesignRect::new(-18.0, -11.5, 36.0, 13.8),
                2.6,
                col,
                chef_edge,
                1.35,
                xf,
            );
            fill_rounded_rect(
                pixmap,
                DesignRect::new(-17.4, -1.2, 34.8, 3.0),
                1.2,
                acc,
                xf,
            );
            for gx in [-7.5_f32, 0.0, 7.5] {
                draw_line(
                    pixmap,
                    (gx, -17.5),
                    (gx * 0.88, -3.5),
                    with_alpha(acc, 165),
                    1.1,
                    xf,
                );
            }
        }
        "bucket-hat" => {
            let xf = crown_f
                .child(0.0, 1.5, -0.05 + subtle_sway)
                .skia_transform(viewport_xf);
            fill_ellipse(pixmap, 0.0, 8.8, 33.0, 6.4, [0x0A, 0x0C, 0x14, 0x36], xf);

            let mut hat = PathBuilder::new();
            hat.move_to(-35.5, 6.2);
            hat.line_to(-23.5, -15.2);
            hat.quad_to(0.0, -18.0, 23.5, -15.2);
            hat.line_to(35.5, 6.2);
            hat.quad_to(0.0, 11.4, -35.5, 6.2);
            hat.close();
            if let Some(hp) = hat.finish() {
                fill_path(pixmap, &hp, col, xf, None);
                stroke_path(pixmap, &hp, outline, 1.45, LineCap::Round, xf, None);
            }

            // Contrasting woven accent band
            let mut band = PathBuilder::new();
            band.move_to(-26.6, -3.8);
            band.quad_to(0.0, -1.6, 26.6, -3.8);
            band.line_to(28.6, 0.4);
            band.quad_to(0.0, 2.8, -28.6, 0.4);
            band.close();
            if let Some(bp) = band.finish() {
                fill_path(pixmap, &bp, acc, xf, None);
            }
        }
        _ => {}
    }
}

fn draw_fish_tag_engraved_label(
    pixmap: &mut Pixmap,
    text_engine: &mut TextEngine,
    fish: CollarFishTagGeom,
    label: &str,
    material: NameTagMaterial,
    vp: &ViewportTransform,
) {
    let (_, _, _, text_col) = fish_tag_material_palette(material);
    let hw = fish.half_w;
    let hh = fish.half_h;
    let font_size = 8.8_f32;
    let line_height = 11.4_f32;
    let body_text_cx = fish.center.0 - hw * 0.10;
    let body_text_w = (hw * 1.28).max(18.0);
    if text_engine.has_fonts() {
        let measured_w = text_engine.measure_single_line_width(label, font_size);
        let tx = body_text_cx - measured_w.min(body_text_w) * 0.5;
        let ty = fish.center.1 - line_height * 0.5 - 0.3;
        let clip = vp.design_rect_to_physical_clip(DesignRect::new(
            body_text_cx - body_text_w * 0.5,
            fish.center.1 - hh + 1.2,
            body_text_w,
            hh * 2.0 - 2.4,
        ));
        let origin_px = vp.design_to_physical(tx, ty);
        let mut pixmap_mut = pixmap.as_mut();
        text_engine.draw_single_line(
            &mut pixmap_mut,
            label,
            (font_size, line_height),
            TextDrawParams {
                origin_px,
                px_scale: vp.design_to_px_scale(),
                rgba: text_col,
                clip,
            },
        );
    } else {
        let xf = vp.skia_transform();
        let tilt = -fish.swing_angle * 0.65;
        let (sin_t, cos_t) = tilt.sin_cos();
        let map_fish = |lx: f32, ly: f32| -> (f32, f32) {
            (
                fish.center.0 + lx * cos_t - ly * sin_t,
                fish.center.1 + lx * sin_t + ly * cos_t,
            )
        };
        let a1 = map_fish(-hw * 0.45, -0.7);
        let b1 = map_fish(hw * 0.28, -0.7);
        draw_line(pixmap, a1, b1, text_col, 1.5, xf);
        let a2 = map_fish(-hw * 0.34, 1.5);
        let b2 = map_fish(hw * 0.16, 1.5);
        draw_line(pixmap, a2, b2, text_col, 1.3, xf);
    }
}

// ---------------------------------------------------------------------------
// Expressive Natural Face (Tighter Eye Spacing, Vertical Iris Gradient, Wide Smooth Gaze)
// ---------------------------------------------------------------------------

fn draw_cat_face(pixmap: &mut Pixmap, layout: &SceneLayout, xf: Transform) {
    let palette = &layout.palette;
    let pose = &layout.pose;

    let happy_blush = matches!(pose.expression, PetExpression::Happy | PetExpression::Love)
        || pose.boop_sneeze_amount > 0.05
        || pose.chin_scratch_amount > 0.10
        || pose.head_pet_amount > 0.10;
    let blush_alpha = if happy_blush { 124_u8 } else { 70_u8 };

    // Soft rosy mochi blush cheeks proportioned to `hw = 45.0` head
    for &sign in &[-1.0_f32, 1.0] {
        let bp = layout.face_pt(sign * 27.6 * layout.width_scale, 13.0);
        fill_radial_ellipse(
            pixmap,
            bp.0,
            bp.1,
            8.8,
            4.8,
            [0xFF, 0x82, 0xA4, blush_alpha],
            [0xFF, 0x82, 0xA4, 0],
            xf,
        );
    }

    // Wider smooth spring-driven pupil gaze (+ cross-eyed convergence during nose-boop!)
    let base_gaze_x = pose.eye_gaze[0] * 4.5;
    let base_gaze_y = pose.eye_gaze[1] * 3.2;
    // Tighter natural eye spacing: ~0.37x of cheek_hw (45.0 * width_scale -> 16.65 * width_scale)
    let eye_offset_x = 0.37 * 45.0 * layout.width_scale;

    for (idx, &sign) in [-1.0_f32, 1.0].iter().enumerate() {
        let eye_center = layout.face_pt(sign * eye_offset_x, 1.2);
        let cross_inward = if pose.boop_sneeze_amount > 0.45 {
            -sign * 3.4 * ((pose.boop_sneeze_amount - 0.45) / 0.55)
        } else {
            0.0
        };
        let gaze = (base_gaze_x + cross_inward, base_gaze_y);
        draw_single_eye(pixmap, palette, pose, eye_center, sign, idx == 1, gaze, xf);
    }

    // Nose (+ optional nose-boop ripple / sneeze puff) & expressive mouth
    let nose_pt = layout.nose_center;
    if pose.boop_sneeze_amount > 0.05 {
        let ring_r = 6.6 + (1.0 - pose.boop_sneeze_amount) * 8.4;
        let ring_a = (pose.boop_sneeze_amount * 195.0).round() as u8;
        stroke_circle(
            pixmap,
            nose_pt.0,
            nose_pt.1,
            ring_r,
            with_alpha([0xFF, 0x94, 0xB8, 0xFF], ring_a),
            1.5,
            xf,
        );
    }
    draw_nose_and_mouth(pixmap, layout, xf);

    // Delicate cheek whiskers rotating with head_tilt
    let whisker_col = if palette.id == "black" {
        [0x4A, 0x4D, 0x58, 0xA8]
    } else {
        with_alpha(palette.outline, 155)
    };
    for &sign in &[-1.0_f32, 1.0] {
        for (wa, wb) in whisker_segments(layout, sign) {
            draw_line(pixmap, wa, wb, whisker_col, 1.15, xf);
        }
    }

    // Floating sleepy "zZ"
    if pose.expression == PetExpression::Sleepy || pose.sleep_amount > 0.55 {
        let z_col = with_alpha(palette.collar_accent, 215);
        let z1 = layout.head_pt(37.5, -21.0);
        let z2 = layout.head_pt(44.5, -29.5);
        draw_tiny_z(pixmap, z1.0, z1.1, 5.2, z_col, xf);
        draw_tiny_z(pixmap, z2.0, z2.1, 7.0, z_col, xf);
    }

    // Orbiting dizzy stars above crown when shaken dizzy!
    if pose.dizzy_amount > 0.08 {
        let star_a = (pose.dizzy_amount * 235.0).round() as u8;
        let star_col = [0xFF, 0xD8, 0x4D, star_a];
        let halo_c = layout.head_pt(0.0, -39.0);
        stroke_ellipse(
            pixmap,
            halo_c.0,
            halo_c.1,
            24.5,
            6.0,
            with_alpha(star_col, star_a / 2),
            1.1,
            xf,
        );
        for k in 0..3 {
            let ang = pose.dizzy_phase * 0.65 + (k as f32) * (TAU / 3.0);
            let sx = halo_c.0 + ang.cos() * 24.5;
            let sy = halo_c.1 + ang.sin() * 6.0;
            fill_circle(pixmap, sx, sy, 2.6, star_col, xf);
        }
    }

    // Chin-scratch floating mini hearts & head-pet happy sparkles
    let heart_amt = pose.chin_scratch_amount.max(pose.head_pet_amount * 0.85);
    if heart_amt > 0.10 {
        let ha = (heart_amt * 230.0).round() as u8;
        let rise = (1.0 - heart_amt) * 7.5;
        for &sign in &[-1.0_f32, 1.0] {
            let hp = layout.head_pt(sign * 43.2, -14.0 - rise);
            draw_mini_heart(pixmap, hp.0, hp.1, 4.4, [0xFF, 0x74, 0xA6, ha], xf);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_single_eye(
    pixmap: &mut Pixmap,
    palette: &BreedPalette,
    pose: &CatPose,
    center: (f32, f32),
    side_sign: f32,
    is_right_eye: bool,
    gaze: (f32, f32),
    xf: Transform,
) {
    let (ex, ey) = center;
    let dark_coat = is_dark_coat(palette.fur_primary);
    let arc_stroke = if dark_coat {
        palette.eyes
    } else {
        with_alpha(
            blend_rgba(palette.outline, [0x24, 0x22, 0x28, 0xFF], 0.45),
            232,
        )
    };

    let force_open = pose.dizzy_amount > 0.05 || pose.boop_sneeze_amount > 0.48;

    // 1. Nose-boop sneeze phase (< 0.48 of boop timer) or explicit Squint (> < chevrons)
    let is_sneeze_squint = pose.boop_sneeze_amount > 0.05
        && pose.boop_sneeze_amount <= 0.48
        && pose.dizzy_amount <= 0.05;
    if !force_open && (pose.expression == PetExpression::Squint || is_sneeze_squint) {
        let mut pb = PathBuilder::new();
        if side_sign < 0.0 {
            pb.move_to(ex - 8.2, ey - 4.4);
            pb.line_to(ex + 6.8, ey + 0.4);
            pb.line_to(ex - 8.2, ey + 5.0);
        } else {
            pb.move_to(ex + 8.2, ey - 4.4);
            pb.line_to(ex - 6.8, ey + 0.4);
            pb.line_to(ex + 8.2, ey + 5.0);
        }
        if let Some(p) = pb.finish() {
            stroke_path(pixmap, &p, arc_stroke, 2.3, LineCap::Round, xf, None);
        }
        return;
    }

    // 2. Joyful upturned happy arcs (Happy, Wink, Yawn, Chin Scratch, or Head Pet)
    let happy_arc = pose.expression == PetExpression::Happy
        || (pose.expression == PetExpression::Wink && is_right_eye)
        || pose.yawn_amount > 0.45
        || pose.chin_scratch_amount > 0.35
        || pose.head_pet_amount > 0.35;
    if !force_open && happy_arc {
        let mut pb = PathBuilder::new();
        pb.move_to(ex - 9.4, ey + 2.4);
        pb.quad_to(ex, ey - 6.8, ex + 9.4, ey + 2.4);
        if let Some(p) = pb.finish() {
            stroke_path(pixmap, &p, arc_stroke, 2.4, LineCap::Round, xf, None);
        }
        return;
    }

    // 3. Peaceful closed sleeping / blink arc
    let effective_close = if force_open {
        0.0
    } else if pose.expression == PetExpression::Sleepy {
        pose.eyelid_closure.max(0.66)
    } else {
        pose.eyelid_closure
    };
    if effective_close >= 0.86 {
        let mut pb = PathBuilder::new();
        pb.move_to(ex - 9.4, ey - 0.3);
        pb.quad_to(ex, ey + 4.6, ex + 9.4, ey - 0.3);
        if let Some(p) = pb.finish() {
            stroke_path(pixmap, &p, arc_stroke, 2.3, LineCap::Round, xf, None);
        }
        return;
    }

    let wide_mul = if pose.expression == PetExpression::Surprised
        || pose.tail_yowl_amount > 0.25
        || pose.scruff_amount > 0.35
        || pose.dizzy_amount > 0.1
    {
        1.10
    } else {
        1.0
    };
    let rx = 10.4 * wide_mul;
    let ry = (9.8 * wide_mul * (1.0 - effective_close * 0.82)).max(2.0);

    let Some(iris_path) = build_ellipse_path(ex, ey, rx, ry) else {
        return;
    };

    // Gentle vertical iris gradient shading (no harsh +1.4px black outer eye-socket rim!)
    let iris_top = darken_rgba(palette.eyes, 28);
    let iris_mid = palette.eyes;
    let iris_bot = lighten_rgba(palette.eyes, 46);
    fill_linear_gradient_path(
        pixmap,
        &iris_path,
        (ex, ey - ry),
        (ex, ey + ry),
        &[(0.0, iris_top), (0.48, iris_mid), (1.0, iris_bot)],
        xf,
        None,
    );

    let iris_mask = build_clip_mask(pixmap.width(), pixmap.height(), &iris_path, xf);

    // Soft translucent lower iris crescent glow
    fill_ellipse_masked(
        pixmap,
        ex + gaze.0 * 0.42,
        ey + ry * 0.28,
        rx * 0.72,
        ry * 0.48,
        with_alpha(lighten_rgba(palette.eyes, 58), 112),
        xf,
        iris_mask.as_ref(),
    );

    // 4. Shake-to-dizzy spinning Archimedean spiral eyes!
    if pose.dizzy_amount > 0.08 {
        draw_dizzy_spiral(
            pixmap,
            ex,
            ey,
            rx * 0.84,
            ry * 0.84,
            side_sign,
            pose.dizzy_phase,
            pose.dizzy_amount,
            xf,
        );
        if !dark_coat {
            stroke_path(
                pixmap,
                &iris_path,
                with_alpha(palette.outline, 90),
                0.85,
                LineCap::Round,
                xf,
                None,
            );
        }
        return;
    }

    // 5. Dilated round vs contracted slit pupil with wider smooth gaze travel
    let dil = pose.pupil_dilation.clamp(0.5, 1.35);
    let pupil_rx = if dil < 0.75 {
        2.4 // sleek vertical slit / startled narrow pupil
    } else {
        4.75 * dil
    };
    let pupil_ry = (ry * (0.66 + 0.10 * dil)).min(ry - 0.9).max(1.6);

    let max_gx = (rx - pupil_rx * 0.72).max(1.2);
    let max_gy = (ry - pupil_ry * 0.65).max(1.0);
    let norm_r = (gaze.0 / max_gx).hypot(gaze.1 / max_gy);
    let clamp_scale = if norm_r > 1.0 { 1.0 / norm_r } else { 1.0 };
    let px_off = gaze.0 * clamp_scale;
    let py_off = gaze.1 * clamp_scale;

    fill_ellipse_masked(
        pixmap,
        ex + px_off,
        ey + py_off,
        pupil_rx,
        pupil_ry,
        [0x13, 0x15, 0x1C, 0xFA],
        xf,
        iris_mask.as_ref(),
    );

    if pose.expression == PetExpression::Love {
        draw_mini_heart(
            pixmap,
            ex - 2.1 + px_off * 0.45,
            ey - 2.2 + py_off * 0.45,
            3.8,
            [0xFF, 0x7A, 0xAA, 0xFF],
            xf,
        );
    } else {
        fill_circle_masked(
            pixmap,
            ex - 3.1 + px_off * 0.48,
            ey - ry * 0.32 + py_off * 0.48,
            2.45,
            [0xFF, 0xFF, 0xFF, 0xFC],
            xf,
            iris_mask.as_ref(),
        );
        fill_circle_masked(
            pixmap,
            ex + 3.0 + px_off * 0.42,
            ey + ry * 0.28 + py_off * 0.42,
            1.2,
            [0xFF, 0xFF, 0xFF, 0xE2],
            xf,
            iris_mask.as_ref(),
        );
    }

    // Whisper-soft natural iris edge definition on light coats (zero thick black socket rim!)
    if !dark_coat {
        stroke_path(
            pixmap,
            &iris_path,
            with_alpha(palette.outline, 88),
            0.85,
            LineCap::Round,
            xf,
            None,
        );
    }

    // Grumpy slanted upper eyelid wedge or heavy sleepy upper lid
    if pose.expression == PetExpression::Angry || pose.tail_yowl_amount > 0.35 {
        let mut lid = PathBuilder::new();
        let inner = (ex - side_sign * (rx + 1.0), ey - ry * 0.15);
        let outer = (ex + side_sign * (rx + 1.0), ey - ry * 0.82);
        lid.move_to(inner.0, inner.1);
        lid.line_to(outer.0, outer.1);
        lid.line_to(outer.0, ey - ry - 1.8);
        lid.line_to(inner.0, ey - ry - 1.8);
        lid.close();
        if let Some(p) = lid.finish() {
            fill_path(pixmap, &p, palette.fur_primary, xf, None);
        }
        draw_line(pixmap, inner, outer, arc_stroke, 2.2, xf);
    } else if pose.expression == PetExpression::Sleepy {
        draw_line(
            pixmap,
            (ex - rx, ey - ry * 0.45),
            (ex + rx, ey - ry * 0.45),
            arc_stroke,
            2.0,
            xf,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_dizzy_spiral(
    pixmap: &mut Pixmap,
    cx: f32,
    cy: f32,
    max_rx: f32,
    max_ry: f32,
    side_sign: f32,
    phase: f32,
    amount: f32,
    xf: Transform,
) {
    const STEPS: usize = 36;
    const MAX_THETA: f32 = 2.25 * TAU;

    let mut pb = PathBuilder::new();
    for i in 0..=STEPS {
        let u = (i as f32) / (STEPS as f32);
        let angle = side_sign * (u * MAX_THETA - phase);
        let x = cx + angle.cos() * (u * max_rx);
        let y = cy + angle.sin() * (u * max_ry);
        if i == 0 {
            pb.move_to(x, y);
        } else {
            pb.line_to(x, y);
        }
    }
    let alpha = (amount.clamp(0.0, 1.0) * 245.0).round() as u8;
    if let Some(p) = pb.finish() {
        stroke_path(
            pixmap,
            &p,
            [0x10, 0x12, 0x1A, alpha],
            1.8,
            LineCap::Round,
            xf,
            None,
        );
    }
    let glint_ang = phase * 0.45 * side_sign;
    fill_circle(
        pixmap,
        cx + glint_ang.cos() * max_rx * 0.36,
        cy + glint_ang.sin() * max_ry * 0.36,
        1.5,
        [0xFF, 0xFF, 0xFF, (alpha / 2).max(90)],
        xf,
    );
}

fn draw_nose_and_mouth(pixmap: &mut Pixmap, layout: &SceneLayout, xf: Transform) {
    let palette = &layout.palette;
    let pose = &layout.pose;
    let (nx, ny) = layout.nose_center;

    // Cute soft inverted-triangle cat nose rotated with head
    let nl = layout.face_pt(-3.9, 10.1);
    let nt = layout.face_pt(0.0, 9.1);
    let nr = layout.face_pt(3.9, 10.1);
    let nb = layout.face_pt(0.0, 15.1);
    let mut nose = PathBuilder::new();
    nose.move_to(nl.0, nl.1);
    nose.quad_to(nt.0, nt.1, nr.0, nr.1);
    nose.quad_to((nr.0 + nb.0) * 0.5 + 0.8, (nr.1 + nb.1) * 0.5, nb.0, nb.1);
    nose.quad_to((nl.0 + nb.0) * 0.5 - 0.8, (nl.1 + nb.1) * 0.5, nl.0, nl.1);
    nose.close();
    if let Some(p) = nose.finish() {
        fill_path(pixmap, &p, palette.nose_paw_pads, xf, None);
    }
    fill_ellipse(
        pixmap,
        nx - 1.0,
        ny - 1.0,
        1.25,
        0.7,
        [0xFF, 0xFF, 0xFF, 0x88],
        xf,
    );

    let mouth_stroke =
        if is_dark_coat(palette.fur_primary) && palette.pattern != BreedPattern::Tuxedo {
            with_alpha(lighten_rgba(palette.outline, 48), 210)
        } else {
            with_alpha(palette.outline, 205)
        };

    let open_amt = pose.yawn_amount.max(pose.tail_yowl_amount * 0.85);
    if open_amt > 0.22 || pose.expression == PetExpression::Surprised {
        // Yawn, tail-yowl, or surprised open pink "o"/"O" mouth!
        let m_pt = layout.face_pt(0.0, 19.0);
        let rx = 3.2 + open_amt * 2.8;
        let ry = 3.6 + open_amt * 3.5;
        fill_and_stroke_ellipse(
            pixmap,
            m_pt.0,
            m_pt.1,
            rx,
            ry,
            [0xEC, 0x7A, 0x92, 0xFF],
            mouth_stroke,
            1.35,
            xf,
        );
    } else {
        // Classic soft goofy-cute "ω" cat mouth
        let ml = layout.face_pt(-7.2, 17.6);
        let mcl = layout.face_pt(-3.6, 21.1);
        let mm = layout.face_pt(0.0, 17.2);
        let mcr = layout.face_pt(3.6, 21.1);
        let mr = layout.face_pt(7.2, 17.6);
        let mut mouth = PathBuilder::new();
        mouth.move_to(ml.0, ml.1);
        mouth.quad_to(mcl.0, mcl.1, mm.0, mm.1);
        mouth.quad_to(mcr.0, mcr.1, mr.0, mr.1);
        if let Some(p) = mouth.finish() {
            stroke_path(pixmap, &p, mouth_stroke, 1.45, LineCap::Round, xf, None);
        }
    }
}

fn draw_mini_heart(pixmap: &mut Pixmap, cx: f32, cy: f32, r: f32, rgba: Rgba, xf: Transform) {
    let mut pb = PathBuilder::new();
    pb.move_to(cx, cy + r * 0.85);
    pb.cubic_to(
        cx - r * 1.2,
        cy + r * 0.1,
        cx - r * 0.9,
        cy - r * 0.95,
        cx,
        cy - r * 0.35,
    );
    pb.cubic_to(
        cx + r * 0.9,
        cy - r * 0.95,
        cx + r * 1.2,
        cy + r * 0.1,
        cx,
        cy + r * 0.85,
    );
    pb.close();
    if let Some(p) = pb.finish() {
        fill_path(pixmap, &p, rgba, xf, None);
    }
}

fn draw_tiny_z(pixmap: &mut Pixmap, x: f32, y: f32, size: f32, rgba: Rgba, xf: Transform) {
    let mut pb = PathBuilder::new();
    pb.move_to(x, y);
    pb.line_to(x + size, y);
    pb.line_to(x, y + size);
    pb.line_to(x + size, y + size);
    if let Some(p) = pb.finish() {
        stroke_path(pixmap, &p, rgba, 1.55, LineCap::Round, xf, None);
    }
}

// ---------------------------------------------------------------------------
// Perspective Trapezoid 65% Keyboard, Angled Magic Trackpad / Mouse & Plush Forelimbs
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn draw_compact_65_keyboard(
    pixmap: &mut Pixmap,
    palette: &BreedPalette,
    kb_quad: PerspectiveQuad,
    orientation: KeyboardOrientation,
    white_keyboard: bool,
    pressed_keys: &BTreeSet<String>,
    impact_keys: &[&str],
    guest_ambient_glow: bool,
    xf: Transform,
) {
    let (
        case_base,
        case_top_far,
        case_top_near,
        case_border,
        plate_well,
        norm_top,
        norm_skirt,
        norm_legend,
        mod_top,
        mod_skirt,
        mod_legend,
    ) = if white_keyboard {
        (
            [0xAE, 0xBA, 0xCA, 0xFF],
            [0xE6, 0xEC, 0xF4, 0xFF],
            [0xF4, 0xF7, 0xFB, 0xFF],
            [0x85, 0x95, 0xAA, 0xFF],
            [0xCB, 0xD5, 0xE2, 0xFF],
            [0xFC, 0xFD, 0xFF, 0xFF],
            [0xC8, 0xD3, 0xE1, 0xFF],
            [0x33, 0x41, 0x55, 0xD8],
            [0xE1, 0xE7, 0xF0, 0xFF],
            [0xB5, 0xC2, 0xD3, 0xFF],
            [0x47, 0x55, 0x69, 0xD6],
        )
    } else {
        (
            [0x0E, 0x11, 0x17, 0xFF],
            [0x1D, 0x22, 0x2D, 0xFF],
            [0x27, 0x2D, 0x3B, 0xFF],
            [0x43, 0x4E, 0x62, 0xFF],
            [0x13, 0x17, 0x20, 0xFF],
            [0x32, 0x39, 0x48, 0xFF],
            [0x1E, 0x23, 0x2E, 0xFF],
            [0xD8, 0xE1, 0xEE, 0xDC],
            [0x26, 0x2C, 0x38, 0xFF],
            [0x17, 0x1B, 0x24, 0xFF],
            [0x9E, 0xAC, 0xC2, 0xD4],
        )
    };

    // Warm orange gamer accents (`W`, `A`, `S`, `D`, `Enter`)
    let orange_top: Rgba = [0xED, 0x7B, 0x34, 0xFF];
    let orange_skirt: Rgba = [0xB4, 0x50, 0x18, 0xFF];
    let orange_legend: Rgba = [0xFF, 0xF8, 0xF0, 0xF2];

    // 1. 3D lower chassis lip + subtle desk contact rim
    let lip_quad = [
        (
            kb_quad.outer[0].0,
            kb_quad.outer[0].1 + kb_quad.lip_depth * 0.5,
        ),
        (
            kb_quad.outer[1].0,
            kb_quad.outer[1].1 + kb_quad.lip_depth * 0.5,
        ),
        (kb_quad.outer[2].0, kb_quad.outer[2].1 + kb_quad.lip_depth),
        (kb_quad.outer[3].0, kb_quad.outer[3].1 + kb_quad.lip_depth),
    ];
    if let Some(lip_path) = build_rounded_quad_path(lip_quad, 5.2) {
        fill_path(pixmap, &lip_path, case_base, xf, None);
    }

    // 2. Top angled trapezoidal keyboard chassis with depth shading
    if let Some(top_path) = build_rounded_quad_path(kb_quad.outer, 5.2) {
        fill_linear_gradient_path(
            pixmap,
            &top_path,
            kb_quad.eval_outer_uv(0.5, 0.0),
            kb_quad.eval_outer_uv(0.5, 1.0),
            &[(0.0, case_top_far), (1.0, case_top_near)],
            xf,
            None,
        );
        stroke_path(
            pixmap,
            &top_path,
            case_border,
            1.35,
            LineCap::Round,
            xf,
            None,
        );
    }

    // 3. Recessed switch-plate well
    let plate_quad = [
        (kb_quad.inner[0].0 - 1.0, kb_quad.inner[0].1 - 0.8),
        (kb_quad.inner[1].0 + 1.0, kb_quad.inner[1].1 - 0.8),
        (kb_quad.inner[2].0 + 1.2, kb_quad.inner[2].1 + 1.2),
        (kb_quad.inner[3].0 - 1.2, kb_quad.inner[3].1 + 1.2),
    ];
    if let Some(well_path) = build_rounded_quad_path(plate_quad, 2.8) {
        fill_path(pixmap, &well_path, plate_well, xf, None);
    }

    // Resolve currently pressed 65% key IDs (held keys + active paw-impact keycaps)
    let mut active_ids: BTreeSet<&'static str> = BTreeSet::new();
    for raw_key in pressed_keys {
        active_ids.insert(resolve_65_key_spec(raw_key).id);
    }
    for raw_key in impact_keys {
        active_ids.insert(resolve_65_key_spec(raw_key).id);
    }
    if guest_ambient_glow && active_ids.is_empty() {
        active_ids.insert("f");
        active_ids.insert("j");
    }

    // 4. Render rows back-to-front (`screen_row = 0..5`) for authentic 3D keycap overlap
    let gap_u = 0.0045_f32;
    let gap_v = 0.016_f32;
    for target_srow in 0..KEY_GRID_65_ROWS {
        for spec in KEYBOARD_KEYS_65 {
            let (su_start, uw, srow) = screen_oriented_key_bounds(spec, orientation);
            if srow != target_srow {
                continue;
            }

            let is_pressed = active_ids.contains(spec.id);
            let u0 = (su_start / KEY_GRID_65_UNITS) + gap_u;
            let u1 = ((su_start + uw) / KEY_GRID_65_UNITS) - gap_u;
            let v0 = (srow as f32 / KEY_GRID_65_ROWS as f32) + gap_v;
            let v1 = ((srow + 1) as f32 / KEY_GRID_65_ROWS as f32) - gap_v;

            let press_sink = if is_pressed { 1.05 } else { 0.0 };
            let skirt_h = if is_pressed { 0.55 } else { 1.45 };

            let base_tl = kb_quad.eval_inner_uv(u0, v0);
            let base_tr = kb_quad.eval_inner_uv(u1, v0);
            let base_br = kb_quad.eval_inner_uv(u1, v1);
            let base_bl = kb_quad.eval_inner_uv(u0, v1);

            let skirt_quad = [
                (base_tl.0, base_tl.1 + press_sink + 0.3),
                (base_tr.0, base_tr.1 + press_sink + 0.3),
                (base_br.0, base_br.1 + press_sink + skirt_h),
                (base_bl.0, base_bl.1 + press_sink + skirt_h),
            ];
            // Sculpted PBT top dish slightly inset from keycap skirt
            let top_quad = [
                (base_tl.0 + 0.38, base_tl.1 + press_sink),
                (base_tr.0 - 0.38, base_tr.1 + press_sink),
                (base_br.0 - 0.32, base_br.1 + press_sink - 0.15),
                (base_bl.0 + 0.32, base_bl.1 + press_sink - 0.15),
            ];

            let (mut cap_top, cap_skirt, legend_col) = match spec.accent {
                KeyAccent::Orange => (orange_top, orange_skirt, orange_legend),
                KeyAccent::Mod => (mod_top, mod_skirt, mod_legend),
                KeyAccent::Normal => (norm_top, norm_skirt, norm_legend),
            };
            if is_pressed {
                cap_top = match spec.accent {
                    KeyAccent::Orange => lighten_rgba(orange_top, 26),
                    _ => blend_rgba(cap_top, palette.collar_accent, 0.58),
                };
            }

            if let Some(sp) = build_rounded_quad_path(skirt_quad, 1.3) {
                fill_path(pixmap, &sp, cap_skirt, xf, None);
            }
            if let Some(tp) = build_rounded_quad_path(top_quad, 1.2) {
                fill_path(pixmap, &tp, cap_top, xf, None);
            }

            draw_keycap_micro_legend(
                pixmap,
                spec.id,
                spec.label,
                top_quad,
                orientation,
                legend_col,
                xf,
            );
        }
    }
}

/// Draw crisp perspective-aligned vector keycap micro-legends rotated 180° toward the cat in
/// [`KeyboardOrientation::Cat`] and upright toward the viewer in [`KeyboardOrientation::Viewer`].
fn draw_keycap_micro_legend(
    pixmap: &mut Pixmap,
    key_id: &str,
    label: &str,
    top_quad: [(f32, f32); 4],
    orientation: KeyboardOrientation,
    legend_col: Rgba,
    xf: Transform,
) {
    let cx = (top_quad[0].0 + top_quad[1].0 + top_quad[2].0 + top_quad[3].0) * 0.25;
    let cy = (top_quad[0].1 + top_quad[1].1 + top_quad[2].1 + top_quad[3].1) * 0.25;
    let hx_vec = (
        (top_quad[1].0 - top_quad[0].0 + top_quad[2].0 - top_quad[3].0) * 0.5,
        (top_quad[1].1 - top_quad[0].1 + top_quad[2].1 - top_quad[3].1) * 0.5,
    );
    let hy_vec = (
        (top_quad[3].0 - top_quad[0].0 + top_quad[2].0 - top_quad[1].0) * 0.5,
        (top_quad[3].1 - top_quad[0].1 + top_quad[2].1 - top_quad[1].1) * 0.5,
    );
    let key_w = hx_vec.0.hypot(hx_vec.1).max(1.0);
    let key_h = hy_vec.0.hypot(hy_vec.1).max(1.0);
    let dir = match orientation {
        KeyboardOrientation::Cat => -1.0_f32,
        KeyboardOrientation::Viewer => 1.0_f32,
    };
    let eu = (hx_vec.0 / key_w * dir, hx_vec.1 / key_w * dir);
    let ev = (hy_vec.0 / key_h * dir, hy_vec.1 / key_h * dir);

    let map_pt = |ox: f32, oy: f32| -> (f32, f32) {
        (cx + eu.0 * ox + ev.0 * oy, cy + eu.1 * ox + ev.1 * oy)
    };

    // Spacebar gets a subtle sculpted stabilizer accent bar near its front edge
    if key_id == "space" {
        let bar_col = with_alpha(legend_col, legend_col[3] / 3);
        draw_line(
            pixmap,
            map_pt(-key_w * 0.16, key_h * 0.18),
            map_pt(key_w * 0.16, key_h * 0.18),
            bar_col,
            0.75,
            xf,
        );
        return;
    }

    if label.is_empty() {
        return;
    }

    let chars: Vec<char> = label.chars().take(3).collect();
    let n = chars.len();
    let gh = (key_h * 0.22).clamp(1.05, 1.55);
    let gw = if n == 1 {
        (key_w * 0.17).clamp(0.85, 1.35)
    } else {
        ((key_w * 0.32) / (n as f32)).clamp(0.58, 0.98)
    };
    let step = gw * 2.45;
    let start_x = -((n.saturating_sub(1) as f32) * step) * 0.5;
    let stroke_w = if n == 1 { 0.72 } else { 0.62 };

    for (idx, ch) in chars.into_iter().enumerate() {
        let char_cx = start_x + (idx as f32) * step;
        for &(x0, y0, x1, y1) in micro_glyph_strokes(ch) {
            let p0 = map_pt(char_cx + x0 * gw, y0 * gh);
            let p1 = map_pt(char_cx + x1 * gw, y1 * gh);
            draw_line(pixmap, p0, p1, legend_col, stroke_w, xf);
        }
    }

    // Subtle tactile homing bumps on F and J
    if matches!(key_id, "f" | "j") {
        let bump_col = with_alpha(legend_col, (u16::from(legend_col[3]) * 3 / 4) as u8);
        draw_line(
            pixmap,
            map_pt(-0.9, key_h * 0.33),
            map_pt(0.9, key_h * 0.33),
            bump_col,
            0.65,
            xf,
        );
    }
}

/// Compact stroke segments `(x0, y0, x1, y1)` in `[-1, 1] x [-1, 1]` for 65% keycap micro-legends.
fn micro_glyph_strokes(ch: char) -> &'static [(f32, f32, f32, f32)] {
    match ch.to_ascii_uppercase() {
        'A' => &[
            (-0.85, 1.0, 0.0, -1.0),
            (0.85, 1.0, 0.0, -1.0),
            (-0.5, 0.25, 0.5, 0.25),
        ],
        'B' => &[
            (-0.8, -1.0, -0.8, 1.0),
            (-0.8, -1.0, 0.6, -1.0),
            (0.6, -1.0, 0.6, 0.0),
            (-0.8, 0.0, 0.7, 0.0),
            (0.7, 0.0, 0.7, 1.0),
            (-0.8, 1.0, 0.7, 1.0),
        ],
        'C' => &[
            (0.75, -0.85, -0.75, -0.85),
            (-0.75, -0.85, -0.75, 0.85),
            (-0.75, 0.85, 0.75, 0.85),
        ],
        'D' => &[
            (-0.8, -1.0, -0.8, 1.0),
            (-0.8, -1.0, 0.45, -0.85),
            (0.45, -0.85, 0.8, 0.0),
            (0.8, 0.0, 0.45, 0.85),
            (0.45, 0.85, -0.8, 1.0),
        ],
        'E' => &[
            (0.75, -1.0, -0.75, -1.0),
            (-0.75, -1.0, -0.75, 1.0),
            (-0.75, 0.0, 0.5, 0.0),
            (-0.75, 1.0, 0.75, 1.0),
        ],
        'F' => &[
            (0.75, -1.0, -0.75, -1.0),
            (-0.75, -1.0, -0.75, 1.0),
            (-0.75, 0.0, 0.5, 0.0),
        ],
        'G' => &[
            (0.75, -0.85, -0.75, -0.85),
            (-0.75, -0.85, -0.75, 0.85),
            (-0.75, 0.85, 0.75, 0.85),
            (0.75, 0.85, 0.75, 0.05),
            (0.1, 0.05, 0.75, 0.05),
        ],
        'H' => &[
            (-0.75, -1.0, -0.75, 1.0),
            (0.75, -1.0, 0.75, 1.0),
            (-0.75, 0.0, 0.75, 0.0),
        ],
        'I' => &[
            (0.0, -1.0, 0.0, 1.0),
            (-0.5, -1.0, 0.5, -1.0),
            (-0.5, 1.0, 0.5, 1.0),
        ],
        'J' => &[
            (0.55, -1.0, 0.55, 0.75),
            (0.55, 0.75, -0.25, 1.0),
            (-0.25, 1.0, -0.7, 0.55),
        ],
        'K' => &[
            (-0.75, -1.0, -0.75, 1.0),
            (0.75, -1.0, -0.75, 0.05),
            (-0.45, -0.1, 0.8, 1.0),
        ],
        'L' => &[(-0.75, -1.0, -0.75, 1.0), (-0.75, 1.0, 0.75, 1.0)],
        'M' => &[
            (-0.85, 1.0, -0.85, -1.0),
            (-0.85, -1.0, 0.0, 0.2),
            (0.0, 0.2, 0.85, -1.0),
            (0.85, -1.0, 0.85, 1.0),
        ],
        'N' => &[
            (-0.75, 1.0, -0.75, -1.0),
            (-0.75, -1.0, 0.75, 1.0),
            (0.75, 1.0, 0.75, -1.0),
        ],
        'O' | '0' => &[
            (-0.75, -0.9, 0.75, -0.9),
            (0.75, -0.9, 0.75, 0.9),
            (0.75, 0.9, -0.75, 0.9),
            (-0.75, 0.9, -0.75, -0.9),
        ],
        'P' => &[
            (-0.75, 1.0, -0.75, -1.0),
            (-0.75, -1.0, 0.7, -1.0),
            (0.7, -1.0, 0.7, 0.0),
            (0.7, 0.0, -0.75, 0.0),
        ],
        'Q' => &[
            (-0.75, -0.9, 0.75, -0.9),
            (0.75, -0.9, 0.75, 0.8),
            (0.75, 0.8, -0.75, 0.8),
            (-0.75, 0.8, -0.75, -0.9),
            (0.15, 0.3, 0.9, 1.05),
        ],
        'R' => &[
            (-0.75, 1.0, -0.75, -1.0),
            (-0.75, -1.0, 0.65, -1.0),
            (0.65, -1.0, 0.65, 0.0),
            (0.65, 0.0, -0.75, 0.0),
            (0.05, 0.0, 0.75, 1.0),
        ],
        'S' | '5' => &[
            (0.7, -0.9, -0.7, -0.9),
            (-0.7, -0.9, -0.7, 0.0),
            (-0.7, 0.0, 0.7, 0.0),
            (0.7, 0.0, 0.7, 0.9),
            (0.7, 0.9, -0.7, 0.9),
        ],
        'T' => &[(-0.85, -1.0, 0.85, -1.0), (0.0, -1.0, 0.0, 1.0)],
        'U' => &[
            (-0.75, -1.0, -0.75, 0.9),
            (-0.75, 0.9, 0.75, 0.9),
            (0.75, 0.9, 0.75, -1.0),
        ],
        'V' => &[(-0.8, -0.9, 0.0, 1.0), (0.8, -0.9, 0.0, 1.0)],
        'W' => &[
            (-0.9, -1.0, -0.45, 1.0),
            (-0.45, 1.0, 0.0, -0.15),
            (0.0, -0.15, 0.45, 1.0),
            (0.45, 1.0, 0.9, -1.0),
        ],
        'X' => &[(-0.8, -1.0, 0.8, 1.0), (0.8, -1.0, -0.8, 1.0)],
        'Y' => &[
            (-0.8, -1.0, 0.0, 0.05),
            (0.8, -1.0, 0.0, 0.05),
            (0.0, 0.05, 0.0, 1.0),
        ],
        'Z' | '2' => &[
            (-0.75, -0.95, 0.75, -0.95),
            (0.75, -0.95, -0.75, 0.95),
            (-0.75, 0.95, 0.75, 0.95),
        ],
        '1' => &[(-0.35, -0.55, 0.1, -1.0), (0.1, -1.0, 0.1, 1.0)],
        '3' => &[
            (-0.7, -0.95, 0.7, -0.95),
            (0.7, -0.95, 0.7, 0.95),
            (-0.35, 0.0, 0.7, 0.0),
            (-0.7, 0.95, 0.7, 0.95),
        ],
        '4' => &[
            (-0.7, -1.0, -0.7, 0.15),
            (-0.7, 0.15, 0.75, 0.15),
            (0.4, -1.0, 0.4, 1.0),
        ],
        '6' => &[
            (0.65, -0.95, -0.7, -0.95),
            (-0.7, -0.95, -0.7, 0.95),
            (-0.7, 0.95, 0.7, 0.95),
            (0.7, 0.95, 0.7, 0.05),
            (0.7, 0.05, -0.7, 0.05),
        ],
        '7' => &[(-0.75, -0.95, 0.75, -0.95), (0.75, -0.95, -0.2, 1.0)],
        '8' => &[
            (-0.7, -0.95, 0.7, -0.95),
            (0.7, -0.95, 0.7, 0.95),
            (0.7, 0.95, -0.7, 0.95),
            (-0.7, 0.95, -0.7, -0.95),
            (-0.7, 0.0, 0.7, 0.0),
        ],
        '9' => &[
            (-0.7, -0.95, 0.7, -0.95),
            (0.7, -0.95, 0.7, 0.95),
            (0.7, 0.95, -0.65, 0.95),
            (-0.7, -0.95, -0.7, 0.0),
            (-0.7, 0.0, 0.7, 0.0),
        ],
        '-' => &[(-0.65, 0.0, 0.65, 0.0)],
        '=' => &[(-0.65, -0.35, 0.65, -0.35), (-0.65, 0.35, 0.65, 0.35)],
        '[' => &[
            (0.35, -0.95, -0.35, -0.95),
            (-0.35, -0.95, -0.35, 0.95),
            (-0.35, 0.95, 0.35, 0.95),
        ],
        ']' => &[
            (-0.35, -0.95, 0.35, -0.95),
            (0.35, -0.95, 0.35, 0.95),
            (0.35, 0.95, -0.35, 0.95),
        ],
        '\\' => &[(-0.55, -0.9, 0.55, 0.9)],
        '/' => &[(0.55, -0.9, -0.55, 0.9)],
        ';' => &[(0.0, -0.45, 0.0, -0.25), (0.05, 0.35, -0.2, 0.85)],
        '\'' => &[(0.0, -0.8, 0.0, -0.2)],
        ',' => &[(0.1, 0.45, -0.2, 0.95)],
        '.' => &[(-0.1, 0.65, 0.1, 0.65)],
        '<' => &[(0.45, -0.65, -0.45, 0.0), (-0.45, 0.0, 0.45, 0.65)],
        '>' => &[(-0.45, -0.65, 0.45, 0.0), (0.45, 0.0, -0.45, 0.65)],
        '^' => &[(-0.65, 0.4, 0.0, -0.45), (0.0, -0.45, 0.65, 0.4)],
        _ => &[(-0.5, 0.0, 0.5, 0.0)],
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_mouse_or_trackpad(
    pixmap: &mut Pixmap,
    palette: &BreedPalette,
    pad_quad: PerspectiveQuad,
    orientation: KeyboardOrientation,
    white_theme: bool,
    trackpad_enabled: bool,
    cursor_pos: [f32; 2],
    click_impulse: f32,
    xf: Transform,
) -> (f32, f32) {
    let anchor = compute_pointer_anchor(pad_quad, trackpad_enabled, orientation, cursor_pos);

    if trackpad_enabled {
        // Angled Magic Trackpad trapezoid wedge
        let (tp_base, tp_far, tp_near, tp_border) = if white_theme {
            (
                [0xB4, 0xC0, 0xCF, 0xFF],
                [0xE9, 0xEE, 0xF5, 0xFF],
                [0xF6, 0xF9, 0xFD, 0xFF],
                [0x86, 0x96, 0xAB, 0xFF],
            )
        } else {
            (
                [0x10, 0x13, 0x1A, 0xFF],
                [0x20, 0x25, 0x31, 0xFF],
                [0x2A, 0x31, 0x40, 0xFF],
                [0x45, 0x50, 0x64, 0xFF],
            )
        };

        // Cat-facing Magic Trackpad has its slightly thicker anodized rail on the cat-near edge;
        // viewer-facing has its front lip toward the bottom.
        let lip_quad = [
            (
                pad_quad.outer[0].0,
                pad_quad.outer[0].1 + pad_quad.lip_depth * 0.4,
            ),
            (
                pad_quad.outer[1].0,
                pad_quad.outer[1].1 + pad_quad.lip_depth * 0.4,
            ),
            (
                pad_quad.outer[2].0,
                pad_quad.outer[2].1 + pad_quad.lip_depth,
            ),
            (
                pad_quad.outer[3].0,
                pad_quad.outer[3].1 + pad_quad.lip_depth,
            ),
        ];
        if let Some(lp) = build_rounded_quad_path(lip_quad, 4.6) {
            fill_path(pixmap, &lp, tp_base, xf, None);
        }
        if let Some(tp_path) = build_rounded_quad_path(pad_quad.outer, 4.6) {
            let (g0, g1) = match orientation {
                KeyboardOrientation::Cat => (tp_near, tp_far),
                KeyboardOrientation::Viewer => (tp_far, tp_near),
            };
            fill_linear_gradient_path(
                pixmap,
                &tp_path,
                pad_quad.eval_outer_uv(0.5, 0.0),
                pad_quad.eval_outer_uv(0.5, 1.0),
                &[(0.0, g0), (1.0, g1)],
                xf,
                None,
            );
            stroke_path(pixmap, &tp_path, tp_border, 1.25, LineCap::Round, xf, None);
        }

        // Orientation rail indicator along the top (cat-facing) or bottom (viewer-facing) edge
        let (rail_v, rail_alpha) = match orientation {
            KeyboardOrientation::Cat => (0.07, 130_u8),
            KeyboardOrientation::Viewer => (0.93, 130_u8),
        };
        draw_line(
            pixmap,
            pad_quad.eval_outer_uv(0.22, rail_v),
            pad_quad.eval_outer_uv(0.78, rail_v),
            with_alpha(tp_border, rail_alpha),
            0.95,
            xf,
        );

        // Soft glass touch glow at mirrored/direct touch point
        fill_radial_ellipse(
            pixmap,
            anchor.0,
            anchor.1,
            5.4 + click_impulse * 2.6,
            4.8 + click_impulse * 2.2,
            with_alpha(palette.collar_accent, 118),
            with_alpha(palette.collar_accent, 0),
            xf,
        );
        fill_circle(
            pixmap,
            anchor.0,
            anchor.1,
            2.2 + click_impulse * 0.6,
            with_alpha(palette.collar_accent, 220),
            xf,
        );
        anchor
    } else {
        // Angled perspective desk mouse mat + cat-facing / viewer-facing wireless mouse
        if let Some(mat_path) = build_rounded_quad_path(pad_quad.outer, 5.2) {
            fill_path(pixmap, &mat_path, [0x18, 0x1D, 0x27, 0xEA], xf, None);
            stroke_path(
                pixmap,
                &mat_path,
                [0x39, 0x42, 0x54, 0xEE],
                1.2,
                LineCap::Round,
                xf,
                None,
            );
        }

        let dir = match orientation {
            KeyboardOrientation::Cat => 1.0_f32, // buttons & scroll wheel face forward (+Y) under cat's toes!
            KeyboardOrientation::Viewer => -1.0_f32, // buttons & scroll wheel face top (-Y) for viewer
        };
        let mx = anchor.0;
        let my = anchor.1 - dir * 1.5;

        let (mouse_top, mouse_bot, mouse_border, seam_col) = if white_theme {
            (
                [0xFC, 0xFD, 0xFF, 0xFF],
                [0xDF, 0xE6, 0xF0, 0xFF],
                [0x64, 0x74, 0x8B, 0xFF],
                [0x94, 0xA3, 0xB8, 0xCC],
            )
        } else {
            (
                [0x38, 0x41, 0x52, 0xFF],
                [0x24, 0x2A, 0x36, 0xFF],
                [0x11, 0x14, 0x1B, 0xFF],
                [0x16, 0x1A, 0x23, 0xD8],
            )
        };

        let (sin_t, cos_t) = pad_quad.tilt_rad.sin_cos();
        let axis_u = (-sin_t, cos_t);
        let axis_n = (cos_t, sin_t);

        // Soft mouse contact shadow on mat
        if let Some(sh) =
            build_oriented_ellipse_path((mx + 0.6, my + 1.6), axis_u, axis_n, 13.6, 10.2)
        {
            fill_path(pixmap, &sh, [0x08, 0x0B, 0x12, 0x58], xf, None);
        }

        if let Some(body_path) = build_oriented_ellipse_path((mx, my), axis_u, axis_n, 13.4, 9.8) {
            fill_linear_gradient_path(
                pixmap,
                &body_path,
                (mx, my - 12.0),
                (mx, my + 12.0),
                &[(0.0, mouse_top), (1.0, mouse_bot)],
                xf,
                None,
            );
            stroke_path(
                pixmap,
                &body_path,
                mouse_border,
                1.35,
                LineCap::Round,
                xf,
                None,
            );
        }

        // Button split seam & scroll wheel oriented toward `dir`
        draw_line(
            pixmap,
            (
                mx - axis_n.0 * 8.6 + axis_u.0 * dir * 2.2,
                my - axis_n.1 * 8.6 + axis_u.1 * dir * 2.2,
            ),
            (
                mx + axis_n.0 * 8.6 + axis_u.0 * dir * 2.2,
                my + axis_n.1 * 8.6 + axis_u.1 * dir * 2.2,
            ),
            seam_col,
            0.9,
            xf,
        );
        draw_line(
            pixmap,
            (mx + axis_u.0 * dir * 2.2, my + axis_u.1 * dir * 2.2),
            (mx + axis_u.0 * dir * 11.8, my + axis_u.1 * dir * 11.8),
            seam_col,
            0.9,
            xf,
        );

        if click_impulse > 0.08 {
            let btn_c = (mx + axis_u.0 * dir * 6.4, my + axis_u.1 * dir * 6.4);
            fill_ellipse(
                pixmap,
                btn_c.0,
                btn_c.1,
                7.2,
                4.6,
                with_alpha(palette.collar_accent, (click_impulse * 145.0) as u8),
                xf,
            );
        }

        // Scroll wheel pill aligned with `axis_u * dir`
        let w0 = (mx + axis_u.0 * dir * 4.6, my + axis_u.1 * dir * 4.6);
        let w1 = (mx + axis_u.0 * dir * 8.8, my + axis_u.1 * dir * 8.8);
        draw_line(pixmap, w0, w1, palette.collar_accent, 2.3, xf);
        anchor
    }
}

fn draw_main_forepaws(
    pixmap: &mut Pixmap,
    layout: &SceneLayout,
    kb_quad: PerspectiveQuad,
    pointer_anchor: (f32, f32),
    pet: &PetState,
    xf: Transform,
) {
    let (left_paw, right_paw) = compute_main_forepaw_targets(layout, kb_quad, pointer_anchor, pet);

    draw_tapered_plush_arm(
        pixmap,
        &layout.palette,
        layout.left_shoulder,
        left_paw,
        -1.0,
        xf,
    );
    draw_tapered_plush_arm(
        pixmap,
        &layout.palette,
        layout.right_shoulder,
        right_paw,
        1.0,
        xf,
    );
}

#[inline]
fn eval_quad(p0: (f32, f32), p1: (f32, f32), p2: (f32, f32), t: f32) -> (f32, f32) {
    let u = 1.0 - t;
    (
        u * u * p0.0 + 2.0 * u * t * p1.0 + t * t * p2.0,
        u * u * p0.1 + 2.0 * u * t * p1.1 + t * t * p2.1,
    )
}

/// Stroke only the lower portion (`t = 0.36..=1.0`) of a quadratic Bézier sleeve edge,
/// feathering both alpha and stroke width from `0` into thin gentle lineart so the shoulder root
/// melts invisibly out of the chest coat fur.
fn stroke_faded_quad_edge(
    pixmap: &mut Pixmap,
    p0: (f32, f32),
    p1: (f32, f32),
    p2: (f32, f32),
    outline: Rgba,
    max_width: f32,
    xf: Transform,
) {
    const T_START: f32 = 0.36;
    const T_FULL: f32 = 0.74;
    const SEGMENTS: usize = 10;

    for idx in 0..SEGMENTS {
        let t0 = T_START + (1.0 - T_START) * (idx as f32 / SEGMENTS as f32);
        let t1 = T_START + (1.0 - T_START) * ((idx + 1) as f32 / SEGMENTS as f32);
        let tm = (t0 + t1) * 0.5;
        let u = ((tm - T_START) / (T_FULL - T_START)).clamp(0.0, 1.0);
        let smooth = u * u * (3.0 - 2.0 * u);
        let alpha = (f32::from(outline[3]) * smooth).round() as u8;
        if alpha == 0 {
            continue;
        }
        let a = eval_quad(p0, p1, p2, t0);
        let b = eval_quad(p0, p1, p2, t1);
        let mut pb = PathBuilder::new();
        pb.move_to(a.0, a.1);
        pb.line_to(b.0, b.1);
        if let Some(seg) = pb.finish() {
            let cap = if idx + 1 == SEGMENTS {
                LineCap::Round
            } else {
                LineCap::Butt
            };
            stroke_path(
                pixmap,
                &seg,
                with_alpha(outline, alpha),
                max_width * (0.52 + 0.48 * smooth),
                cap,
                xf,
                None,
            );
        }
    }
}

fn build_oriented_ellipse_path(
    center: (f32, f32),
    axis_u: (f32, f32),
    axis_n: (f32, f32),
    r_u: f32,
    r_n: f32,
) -> Option<Path> {
    if r_u <= 0.0 || r_n <= 0.0 {
        return None;
    }
    const KAPPA: f32 = 0.552_284_8;
    let map = |cu: f32, cn: f32| -> (f32, f32) {
        (
            center.0 + axis_u.0 * (cu * r_u) + axis_n.0 * (cn * r_n),
            center.1 + axis_u.1 * (cu * r_u) + axis_n.1 * (cn * r_n),
        )
    };

    let p_front = map(1.0, 0.0);
    let p_pos = map(0.0, 1.0);
    let p_back = map(-1.0, 0.0);
    let p_neg = map(0.0, -1.0);

    let c0a = map(1.0, KAPPA);
    let c0b = map(KAPPA, 1.0);
    let c1a = map(-KAPPA, 1.0);
    let c1b = map(-1.0, KAPPA);
    let c2a = map(-1.0, -KAPPA);
    let c2b = map(-KAPPA, -1.0);
    let c3a = map(KAPPA, -1.0);
    let c3b = map(1.0, -KAPPA);

    let mut pb = PathBuilder::new();
    pb.move_to(p_front.0, p_front.1);
    pb.cubic_to(c0a.0, c0a.1, c0b.0, c0b.1, p_pos.0, p_pos.1);
    pb.cubic_to(c1a.0, c1a.1, c1b.0, c1b.1, p_back.0, p_back.1);
    pb.cubic_to(c2a.0, c2a.1, c2b.0, c2b.1, p_neg.0, p_neg.1);
    pb.cubic_to(c3a.0, c3a.1, c3b.0, c3b.1, p_front.0, p_front.1);
    pb.close();
    pb.finish()
}

/// Build an open C-arc around the outer ~240° of the mitten paw (`-0.66*PI..=+0.66*PI` around
/// the front toe tip `theta = 0`), leaving the inner wrist junction open so the forearm melts
/// directly into the paw without a sticker ring.
fn build_open_paw_contour_path(
    center: (f32, f32),
    axis_u: (f32, f32),
    axis_n: (f32, f32),
    r_u: f32,
    r_n: f32,
) -> Option<Path> {
    if r_u <= 0.0 || r_n <= 0.0 {
        return None;
    }
    const STEPS: usize = 20;
    let max_ang = 0.66 * PI;
    let mut pb = PathBuilder::new();
    for i in 0..=STEPS {
        let frac = (i as f32) / (STEPS as f32);
        let theta = -max_ang + 2.0 * max_ang * frac;
        let (sin_t, cos_t) = theta.sin_cos();
        let px = center.0 + axis_u.0 * (r_u * cos_t) + axis_n.0 * (r_n * sin_t);
        let py = center.1 + axis_u.1 * (r_u * cos_t) + axis_n.1 * (r_n * sin_t);
        if i == 0 {
            pb.move_to(px, py);
        } else {
            pb.line_to(px, py);
        }
    }
    pb.finish()
}

/// Draw a tapered plush forelimb with a fur-colored shoulder merge cap, authentic breed sleeve
/// markings (including Calico viewer-left long orange sleeve + viewer-right compact upper dark
/// arm patch + crisp white paws), thin gentle outline fade, and zero flashy ripple rings.
fn draw_tapered_plush_arm(
    pixmap: &mut Pixmap,
    palette: &BreedPalette,
    shoulder: (f32, f32),
    paw: ForepawTarget,
    side_sign: f32,
    xf: Transform,
) {
    let paw_pos = paw.paw_pos;
    let lift = paw.lift_frac.clamp(0.0, 1.0);
    let contact = paw.contact_impulse.clamp(0.0, 1.0);
    let dx = paw_pos.0 - shoulder.0;
    let dy = paw_pos.1 - shoulder.1;
    let len = dx.hypot(dy).max(1.0);
    let ux = dx / len;
    let uy = dy / len;
    let nx = -uy;
    let ny = ux;

    let tuck_u = ((50.0 - len) / 22.0).clamp(0.0, 1.0);
    let wrist_dist = (len - (4.8 - tuck_u * 1.2)).max(4.0);
    let wx = shoulder.0 + ux * wrist_dist;
    let wy = shoulder.1 + uy * wrist_dist;

    let r_shoulder = 11.0_f32;
    let r_wrist = 7.7 + tuck_u * 0.7;
    let bow = (len * 0.055 + tuck_u * 1.8).min(5.2);
    let mid_x = (shoulder.0 + wx) * 0.5 + side_sign * bow;
    let mid_y = (shoulder.1 + wy) * 0.5 - (1.6 - tuck_u * 0.6);

    let r_mid = r_shoulder * (0.90 + tuck_u * 0.04);
    let s_pos = (shoulder.0 + nx * r_shoulder, shoulder.1 + ny * r_shoulder);
    let s_neg = (shoulder.0 - nx * r_shoulder, shoulder.1 - ny * r_shoulder);
    let m_pos = (mid_x + nx * r_mid, mid_y + ny * r_mid);
    let m_neg = (mid_x - nx * r_mid, mid_y - ny * r_mid);
    let w_pos = (wx + nx * r_wrist, wy + ny * r_wrist);
    let w_neg = (wx - nx * r_wrist, wy - ny * r_wrist);

    // Grounded contact shadow anchored on the keycap/desk surface below the mitten paw:
    // higher lift softens & slightly narrows the shadow; firm contact darkens & widens it.
    let shadow_scale = (1.0 - lift * 0.24 + contact * 0.12).clamp(0.68, 1.18);
    let shadow_a = (22.0 * (1.0 - lift * 0.45) + contact * 48.0)
        .round()
        .clamp(0.0, 74.0) as u8;
    fill_ellipse(
        pixmap,
        paw.shadow_pos.0,
        paw.shadow_pos.1,
        9.8 * shadow_scale,
        4.5 * shadow_scale,
        [0x08, 0x0B, 0x12, shadow_a],
        xf,
    );

    // 1. Fur-colored shoulder merge cap + plush tapered sleeve fill
    let is_calico_left = palette.pattern == BreedPattern::Calico && side_sign < 0.0;
    let is_calico_right = palette.pattern == BreedPattern::Calico && side_sign > 0.0;
    let shoulder_cap_col = if is_calico_left {
        palette.fur_secondary
    } else {
        palette.fur_primary
    };
    fill_circle(
        pixmap,
        shoulder.0,
        shoulder.1,
        r_shoulder * 1.05,
        shoulder_cap_col,
        xf,
    );

    let mut sleeve = PathBuilder::new();
    sleeve.move_to(s_pos.0, s_pos.1);
    sleeve.quad_to(m_pos.0, m_pos.1, w_pos.0, w_pos.1);
    sleeve.line_to(w_neg.0, w_neg.1);
    sleeve.quad_to(m_neg.0, m_neg.1, s_neg.0, s_neg.1);
    sleeve.close();
    if let Some(sleeve_path) = sleeve.finish() {
        let base_sleeve_col = if is_calico_left {
            palette.fur_secondary
        } else {
            palette.fur_primary
        };
        fill_path(pixmap, &sleeve_path, base_sleeve_col, xf, None);

        if let Some(sleeve_mask) =
            build_clip_mask(pixmap.width(), pixmap.height(), &sleeve_path, xf)
        {
            if is_calico_left {
                // Long warm-orange sleeve transitioning cleanly into crisp white lower wrist cuff
                let cuff_c = (
                    shoulder.0 + ux * (wrist_dist * 0.90),
                    shoulder.1 + uy * (wrist_dist * 0.90),
                );
                if let Some(cuff_p) = build_oriented_ellipse_path(
                    cuff_c,
                    (ux, uy),
                    (nx, ny),
                    wrist_dist * 0.24,
                    r_wrist * 1.35,
                ) {
                    fill_path(
                        pixmap,
                        &cuff_p,
                        palette.belly_muzzle,
                        xf,
                        Some(&sleeve_mask),
                    );
                }
            } else if is_calico_right {
                // Compact upper dark charcoal arm patch on outer upper bicep; forearm & paw stay crisp white!
                let patch_c = (
                    shoulder.0 + ux * (wrist_dist * 0.30) + side_sign * 3.2,
                    shoulder.1 + uy * (wrist_dist * 0.30),
                );
                if let Some(patch_p) = build_oriented_ellipse_path(
                    patch_c,
                    (ux, uy),
                    (nx, ny),
                    (wrist_dist * 0.28).max(7.5),
                    r_shoulder * 0.92,
                ) {
                    fill_path(
                        pixmap,
                        &patch_p,
                        palette.fur_patch_alt,
                        xf,
                        Some(&sleeve_mask),
                    );
                }
            } else if palette.pattern == BreedPattern::Siamese {
                // Soft gradient Siamese seal-point stocking fading smoothly up the forearm
                fill_linear_gradient_path(
                    pixmap,
                    &sleeve_path,
                    (
                        shoulder.0 + ux * (wrist_dist * 0.35),
                        shoulder.1 + uy * (wrist_dist * 0.35),
                    ),
                    (wx, wy),
                    &[
                        (0.0, with_alpha(palette.fur_secondary, 0)),
                        (1.0, palette.fur_secondary),
                    ],
                    xf,
                    Some(&sleeve_mask),
                );
            } else if palette.pattern == BreedPattern::Tabby {
                for &frac in &[0.46_f32, 0.68] {
                    let sc = (
                        shoulder.0 + ux * (wrist_dist * frac),
                        shoulder.1 + uy * (wrist_dist * frac),
                    );
                    if let Some(sp) =
                        build_oriented_ellipse_path(sc, (ux, uy), (nx, ny), 2.1, r_mid * 0.85)
                    {
                        fill_path(
                            pixmap,
                            &sp,
                            with_alpha(palette.fur_secondary, 190),
                            xf,
                            Some(&sleeve_mask),
                        );
                    }
                }
            }
        }
    }

    let paw_color = match palette.pattern {
        BreedPattern::Tuxedo | BreedPattern::Calico => palette.belly_muzzle,
        BreedPattern::Siamese => palette.fur_secondary,
        _ => palette.fur_primary,
    };

    // 2. Rounded plush mitten paw oriented along the limb direction
    let squash = 1.0 + contact * 0.18;
    let paw_along = (8.4 + tuck_u * 0.6) / squash.sqrt();
    let paw_across = (10.0 + tuck_u * 0.45) * squash;
    fill_circle(pixmap, wx, wy, r_wrist * 0.96, paw_color, xf);
    if let Some(paw_fill) =
        build_oriented_ellipse_path(paw_pos, (ux, uy), (nx, ny), paw_along, paw_across)
    {
        fill_path(pixmap, &paw_fill, paw_color, xf, None);
    }

    // 3. Thin gentle faded sleeve outlines (0% over upper 36% shoulder root -> 100% toward wrist)
    let (sleeve_outline, sleeve_outline_w) = coat_outline_style(palette);
    let (paw_outline, paw_outline_w) = paw_outline_style(palette, paw_color);
    stroke_faded_quad_edge(
        pixmap,
        s_pos,
        m_pos,
        w_pos,
        sleeve_outline,
        (sleeve_outline_w - 0.06).max(1.10),
        xf,
    );
    stroke_faded_quad_edge(
        pixmap,
        s_neg,
        m_neg,
        w_neg,
        sleeve_outline,
        (sleeve_outline_w - 0.06).max(1.10),
        xf,
    );

    // 4. Open-wrist rounded mitten outline + delicate toe-bean creases
    if let Some(paw_arc) =
        build_open_paw_contour_path(paw_pos, (ux, uy), (nx, ny), paw_along, paw_across)
    {
        stroke_path(
            pixmap,
            &paw_arc,
            paw_outline,
            paw_outline_w,
            LineCap::Round,
            xf,
            None,
        );
    }

    let crease_col = with_alpha(
        paw_outline,
        (u16::from(paw_outline[3]) * 3 / 4).min(165) as u8,
    );
    for &bean_sign in &[-1.0_f32, 1.0] {
        let u0 = paw_along * 0.28;
        let u1 = paw_along * 0.78;
        let n0 = bean_sign * paw_across * 0.30;
        let n1 = bean_sign * paw_across * 0.33;
        draw_line(
            pixmap,
            (paw_pos.0 + ux * u0 + nx * n0, paw_pos.1 + uy * u0 + ny * n0),
            (paw_pos.0 + ux * u1 + nx * n1, paw_pos.1 + uy * u1 + ny * n1),
            crease_col,
            1.05,
            xf,
        );
    }
}

// ---------------------------------------------------------------------------
// Guest Companion Props & Local-Only Guest Typing Feedback
// ---------------------------------------------------------------------------

fn draw_guest_under_prop(
    pixmap: &mut Pixmap,
    palette: &BreedPalette,
    cx: f32,
    prop: CompanionProp,
    xf: Transform,
) {
    let (outline_col, outline_w) = coat_outline_style(palette);
    match prop {
        CompanionProp::Cushion => {
            fill_and_stroke_ellipse(
                pixmap,
                cx,
                223.0,
                63.0,
                18.5,
                with_alpha(palette.collar_accent, 225),
                outline_col,
                outline_w,
                xf,
            );
            fill_ellipse(
                pixmap,
                cx,
                220.5,
                53.0,
                13.5,
                lighten_rgba(palette.collar_accent, 42),
                xf,
            );
        }
        CompanionProp::Scratcher => {
            let board = DesignRect::new(cx - 64.0, 214.0, 128.0, 26.0);
            fill_and_stroke_rounded_rect(
                pixmap,
                board,
                7.0,
                [0xC9, 0x97, 0x64, 0xFF],
                [0x6B, 0x48, 0x28, 0xE6],
                1.5,
                xf,
            );
            let inner = DesignRect::new(cx - 56.0, 219.0, 112.0, 16.0);
            fill_rounded_rect(pixmap, inner, 4.0, [0xA9, 0x79, 0x4B, 0xFF], xf);
        }
        _ => {}
    }
}

fn draw_guest_foreground_prop_and_paws(
    pixmap: &mut Pixmap,
    layout: &SceneLayout,
    guest: &GuestPetState,
    keyboard_orientation: KeyboardOrientation,
    white_keyboard: bool,
    xf: Transform,
) {
    let cx = layout.cat_cx;
    let palette = &layout.palette;
    let (l_pt, l_pulse, r_pt, r_pulse) = compute_guest_forepaws(layout, guest);

    match guest.prop {
        CompanionProp::Keyboard => {
            let kb_quad = layout
                .keyboard_quad
                .unwrap_or_else(|| PerspectiveQuad::keyboard_65(159.0));
            let empty = BTreeSet::new();
            let typing_active = guest.is_typing_badge_visible();
            draw_compact_65_keyboard(
                pixmap,
                palette,
                kb_quad,
                keyboard_orientation,
                white_keyboard,
                &empty,
                &[],
                typing_active,
                xf,
            );
        }
        CompanionProp::Book => {
            let book = DesignRect::new(cx - 48.0, 222.0, 96.0, 36.0);
            fill_and_stroke_rounded_rect(
                pixmap,
                book,
                5.0,
                [0x47, 0x55, 0x69, 0xFF],
                [0x1E, 0x29, 0x3B, 0xFF],
                1.8,
                xf,
            );
            let left_page = DesignRect::new(cx - 44.0, 225.0, 42.5, 30.0);
            let right_page = DesignRect::new(cx + 1.5, 225.0, 42.5, 30.0);
            fill_rounded_rect(pixmap, left_page, 2.5, [0xFF, 0xFB, 0xEB, 0xFF], xf);
            fill_rounded_rect(pixmap, right_page, 2.5, [0xFF, 0xFB, 0xEB, 0xFF], xf);
            draw_line(
                pixmap,
                (cx, 225.0),
                (cx, 257.0),
                [0xF4, 0x3F, 0x5E, 0xFF],
                2.2,
                xf,
            );
        }
        CompanionProp::Pure
        | CompanionProp::Cafe
        | CompanionProp::Cushion
        | CompanionProp::Scratcher => {}
    }

    draw_tapered_plush_arm(
        pixmap,
        palette,
        layout.left_shoulder,
        ForepawTarget::grounded(l_pt, l_pulse),
        -1.0,
        xf,
    );
    draw_tapered_plush_arm(
        pixmap,
        palette,
        layout.right_shoulder,
        ForepawTarget::grounded(r_pt, r_pulse),
        1.0,
        xf,
    );

    if guest.prop == CompanionProp::Cafe {
        let mug_x = cx + 30.0;
        let mug_y = 229.0;
        fill_ellipse(
            pixmap,
            mug_x,
            mug_y + 11.0,
            14.0,
            4.5,
            [0x8B, 0x5A, 0x2B, 0xFF],
            xf,
        );
        fill_and_stroke_rounded_rect(
            pixmap,
            DesignRect::new(mug_x - 9.5, mug_y - 6.0, 19.0, 17.0),
            4.0,
            [0xFF, 0xF7, 0xED, 0xFF],
            [0x47, 0x38, 0x2E, 0xFF],
            1.6,
            xf,
        );
        fill_ellipse(
            pixmap,
            mug_x,
            mug_y - 4.5,
            7.2,
            2.5,
            [0x7C, 0x4A, 0x27, 0xFF],
            xf,
        );
    }
}

/// Draw `#vg-typing-badge`-style rounded pill with mini keyboard icon + animated 3 dots.
fn draw_guest_typing_badge(
    pixmap: &mut Pixmap,
    rect: DesignRect,
    alpha_factor: f32,
    remaining_secs: f32,
    xf: Transform,
) {
    let a = alpha_factor.clamp(0.0, 1.0);
    if a <= 0.004 {
        return;
    }

    let bg_a = (224.0 * a).round() as u8;
    let border_a = (168.0 * a).round() as u8;
    let icon_a = (250.0 * a).round() as u8;
    if bg_a == 0 && icon_a == 0 {
        return;
    }

    let radius = rect.h * 0.5;
    fill_and_stroke_rounded_rect(
        pixmap,
        rect,
        radius,
        [14, 18, 28, bg_a],
        [166, 226, 46, border_a],
        1.4,
        xf,
    );

    let kb_icon = DesignRect::new(rect.x + 9.0, rect.y + 5.5, 22.0, 13.0);
    let lime_light = [0xEA, 0xFF, 0x9E, icon_a];
    stroke_rounded_rect(pixmap, kb_icon, 2.5, lime_light, 1.3, xf);
    for row in 0..2 {
        for col in 0..4 {
            let kx = kb_icon.x + 3.2 + (col as f32) * 4.4;
            let ky = kb_icon.y + 3.0 + (row as f32) * 3.4;
            fill_rounded_rect(
                pixmap,
                DesignRect::new(kx, ky, 2.4, 1.9),
                0.5,
                lime_light,
                xf,
            );
        }
    }
    fill_rounded_rect(
        pixmap,
        DesignRect::new(kb_icon.x + 5.5, kb_icon.y + 9.6, 11.0, 1.7),
        0.6,
        lime_light,
        xf,
    );

    let elapsed = (GUEST_TYPING_BADGE_DURATION_SECS - remaining_secs).max(0.0);
    for idx in 0..3 {
        let phase = (elapsed * 1.65 - (idx as f32) * 0.20).rem_euclid(1.0);
        let bounce = (phase * TAU).sin().max(0.0);
        let dot_x = rect.x + 44.0 + (idx as f32) * 12.5;
        let dot_y = rect.y + rect.h * 0.53 - bounce * 2.6;
        let dot_alpha = ((0.45 + 0.55 * bounce) * 255.0 * a)
            .round()
            .clamp(0.0, 255.0) as u8;
        fill_circle(pixmap, dot_x, dot_y, 3.0, [0xD8, 0xF8, 0x5A, dot_alpha], xf);
    }
}

// ---------------------------------------------------------------------------
// Speech / Chat Bubble, Name Tag & Inline-Chat Compose Overlay
// ---------------------------------------------------------------------------

fn draw_floating_key_bubbles(
    pixmap: &mut Pixmap,
    text_engine: &mut TextEngine,
    bubbles: &[FloatingKeyBubble],
    palette: &BreedPalette,
    vp: &ViewportTransform,
) {
    let xf = vp.skia_transform();
    let font_size = 9.5_f32;
    let line_height = 12.5_f32;

    for (cap, bubble) in layout_floating_key_bubbles(bubbles) {
        let alpha = bubble.alpha_factor();
        let bevel_a = (210.0 * alpha).round() as u8;
        let fill_a = (246.0 * alpha).round() as u8;
        let border_a = (196.0 * alpha).round() as u8;
        let text_a = (248.0 * alpha).round() as u8;
        if fill_a == 0 {
            continue;
        }

        // 3D PBT keycap lower bevel
        fill_rounded_rect(
            pixmap,
            DesignRect::new(cap.x, cap.y + 1.8, cap.w, cap.h),
            5.0,
            [0xB8, 0xC2, 0xD1, bevel_a],
            xf,
        );
        // Keycap top surface + crisp outline
        fill_and_stroke_rounded_rect(
            pixmap,
            cap,
            5.0,
            [0xFC, 0xFD, 0xFF, fill_a],
            [0x24, 0x2B, 0x38, border_a],
            1.2,
            xf,
        );
        // Subtle breed accent bottom glint
        draw_line(
            pixmap,
            (cap.x + 4.5, cap.y + cap.h - 2.2),
            (cap.x + cap.w - 4.5, cap.y + cap.h - 2.2),
            with_alpha(palette.collar_accent, (150.0 * alpha).round() as u8),
            1.3,
            xf,
        );

        if text_engine.has_fonts() {
            let measured_w = text_engine.measure_single_line_width(&bubble.label, font_size);
            let inner_pad = 3.0_f32;
            let avail_w = (cap.w - inner_pad * 2.0).max(4.0);
            let text_x = cap.x + inner_pad + ((avail_w - measured_w).max(0.0)) * 0.5;
            let text_y = cap.y + (cap.h - line_height) * 0.5 - 0.6;
            let clip = vp.design_rect_to_physical_clip(DesignRect::new(
                cap.x + 2.0,
                cap.y + 1.0,
                cap.w - 4.0,
                cap.h - 2.5,
            ));
            let origin_px = vp.design_to_physical(text_x, text_y);
            let mut pixmap_mut = pixmap.as_mut();
            text_engine.draw_single_line(
                &mut pixmap_mut,
                &bubble.label,
                (font_size, line_height),
                TextDrawParams {
                    origin_px,
                    px_scale: vp.design_to_px_scale(),
                    rgba: [0x18, 0x1E, 0x29, text_a],
                    clip,
                },
            );
        } else {
            // Zero-font headless fallback vector keycap legend
            let mid_x = cap.x + cap.w * 0.5;
            let mid_y = cap.y + cap.h * 0.48;
            let half = (cap.w * 0.24).clamp(3.0, 9.0);
            draw_line(
                pixmap,
                (mid_x - half, mid_y),
                (mid_x + half, mid_y),
                [0x18, 0x1E, 0x29, text_a],
                1.6,
                xf,
            );
        }
    }
}

fn draw_speech_bubble(
    pixmap: &mut Pixmap,
    text_engine: &mut TextEngine,
    bubble: &SpeechBubble,
    anchor_cx: f32,
    anchor_bottom_y: f32,
    palette: &BreedPalette,
    vp: &ViewportTransform,
) {
    let alpha_f = bubble.alpha_factor();
    if alpha_f <= 0.01 {
        return;
    }

    let font_size = 11.5_f32;
    let line_height = 15.0_f32;
    let max_text_w = 216.0_f32;
    let max_lines = 3_usize;

    let shaped =
        text_engine.shape_bubble_text(&bubble.text, font_size, line_height, max_text_w, max_lines);

    let pad_x = 11.0;
    let pad_y = 7.5;
    let box_w = (shaped.width_design + pad_x * 2.0).clamp(46.0, 260.0);
    let box_h = (shaped.height_design + pad_y * 2.0).clamp(28.0, 66.0);
    let box_x = (anchor_cx - box_w * 0.5).clamp(16.0, CANONICAL_LOGICAL_WIDTH - 16.0 - box_w);
    let box_y = (anchor_bottom_y - box_h - 7.0).max(12.0);
    let card = DesignRect::new(box_x, box_y, box_w, box_h);

    let xf = vp.skia_transform();
    let card_a = (244.0 * alpha_f).round() as u8;
    let shadow_a = (48.0 * alpha_f).round() as u8;
    let border_a = (210.0 * alpha_f).round() as u8;
    let text_a = (250.0 * alpha_f).round() as u8;

    fill_rounded_rect(
        pixmap,
        DesignRect::new(card.x, card.y + 2.2, card.w, card.h),
        11.0,
        [15, 23, 42, shadow_a],
        xf,
    );

    let tip_x = anchor_cx.clamp(card.x + 14.0, card.x + card.w - 14.0);
    let mut tail_pb = PathBuilder::new();
    tail_pb.move_to(tip_x - 6.0, card.y + card.h - 1.5);
    tail_pb.line_to(tip_x, card.y + card.h + 6.5);
    tail_pb.line_to(tip_x + 6.0, card.y + card.h - 1.5);
    tail_pb.close();

    fill_and_stroke_rounded_rect(
        pixmap,
        card,
        11.0,
        [252, 253, 255, card_a],
        with_alpha(palette.outline, border_a),
        1.5,
        xf,
    );
    if let Some(tp) = tail_pb.finish() {
        fill_path(pixmap, &tp, [252, 253, 255, card_a], xf, None);
    }

    let text_clip = vp.design_rect_to_physical_clip(DesignRect::new(
        card.x + pad_x - 1.0,
        card.y + pad_y - 1.0,
        card.w - (pad_x - 1.0) * 2.0,
        card.h - (pad_y - 1.0) * 2.0,
    ));
    let origin_px = vp.design_to_physical(card.x + pad_x, card.y + pad_y);
    let mut pixmap_mut = pixmap.as_mut();
    text_engine.draw_shaped_bubble(
        &mut pixmap_mut,
        &shaped,
        TextDrawParams {
            origin_px,
            px_scale: vp.design_to_px_scale(),
            rgba: [24, 28, 38, text_a],
            clip: text_clip,
        },
        max_lines,
    );
}

fn draw_name_tag_pill(
    pixmap: &mut Pixmap,
    text_engine: &mut TextEngine,
    label: &str,
    center_x: f32,
    palette: &BreedPalette,
    vp: &ViewportTransform,
) {
    let font_size = 10.5_f32;
    let line_height = 14.0_f32;
    let measured_w = text_engine.measure_single_line_width(label, font_size);
    let pill_w = (measured_w + 28.0).clamp(64.0, 176.0);
    let pill = DesignRect::new(center_x - pill_w * 0.5, 283.0, pill_w, 20.0);

    let xf = vp.skia_transform();
    fill_and_stroke_rounded_rect(
        pixmap,
        pill,
        10.0,
        [16, 20, 30, 224],
        with_alpha(palette.collar_accent, 155),
        1.3,
        xf,
    );
    fill_circle(
        pixmap,
        pill.x + 10.0,
        pill.y + pill.h * 0.5,
        3.2,
        palette.collar_accent,
        xf,
    );

    let text_x = pill.x + 17.5 + ((pill.w - 24.0 - measured_w).max(0.0)) * 0.5;
    let text_y = pill.y + (pill.h - line_height) * 0.5;
    let clip = vp.design_rect_to_physical_clip(DesignRect::new(
        pill.x + 15.0,
        pill.y + 1.0,
        pill.w - 20.0,
        pill.h - 2.0,
    ));
    let origin_px = vp.design_to_physical(text_x, text_y);
    let mut pixmap_mut = pixmap.as_mut();
    text_engine.draw_single_line(
        &mut pixmap_mut,
        label,
        (font_size, line_height),
        TextDrawParams {
            origin_px,
            px_scale: vp.design_to_px_scale(),
            rgba: [241, 245, 249, 250],
            clip,
        },
    );
}

fn draw_inline_chat_overlay(
    pixmap: &mut Pixmap,
    text_engine: &mut TextEngine,
    compose: &InlineChatCompose,
    palette: &BreedPalette,
    vp: &ViewportTransform,
) {
    let bar = DesignRect::new(20.0, 282.0, 275.0, 28.0);
    let xf = vp.skia_transform();

    fill_and_stroke_rounded_rect(
        pixmap,
        bar,
        10.0,
        [15, 20, 30, 238],
        with_alpha(palette.collar_accent, 210),
        1.6,
        xf,
    );

    fill_circle(
        pixmap,
        bar.x + 11.5,
        bar.y + bar.h * 0.5,
        3.5,
        palette.collar_accent,
        xf,
    );

    let text_box = DesignRect::new(bar.x + 21.0, bar.y + 5.5, bar.w - 30.0, bar.h - 11.0);
    let font_size = 11.5_f32;
    let line_height = 16.0_f32;

    let shaped = text_engine.shape_inline_chat(
        compose,
        font_size,
        line_height,
        text_box.w,
        [241, 245, 249],
        [255, 232, 133],
    );

    let clip = vp.design_rect_to_physical_clip(text_box);
    let origin_px = vp.design_to_physical(text_box.x, text_box.y);
    {
        let mut pixmap_mut = pixmap.as_mut();
        text_engine.draw_shaped_inline_chat(
            &mut pixmap_mut,
            &shaped,
            TextDrawParams {
                origin_px,
                px_scale: vp.design_to_px_scale(),
                rgba: [241, 245, 249, 252],
                clip,
            },
        );
    }

    if let Some((pre_x0, pre_x1)) = shaped.preedit_span_design {
        let ux0 = (text_box.x + pre_x0 - shaped.scroll_x_design)
            .clamp(text_box.x, text_box.x + text_box.w);
        let ux1 = (text_box.x + pre_x1 - shaped.scroll_x_design)
            .clamp(text_box.x, text_box.x + text_box.w);
        if ux1 > ux0 + 0.5 {
            let uy = (text_box.y + shaped.baseline_y_design + 2.2).min(bar.y + bar.h - 3.5);
            draw_line(pixmap, (ux0, uy), (ux1, uy), [255, 232, 133, 245], 1.6, xf);
        }
    }

    let caret_dx = (text_box.x + shaped.caret_x_design - shaped.scroll_x_design)
        .clamp(text_box.x, text_box.x + text_box.w - 1.0);
    draw_line(
        pixmap,
        (caret_dx, bar.y + 6.5),
        (caret_dx, bar.y + bar.h - 6.5),
        palette.collar_accent,
        1.7,
        xf,
    );
}

// ---------------------------------------------------------------------------
// Low-level `tiny-skia` Vector, Gradient & Mask Helpers
// ---------------------------------------------------------------------------

#[inline]
fn paint_from_rgba(rgba: Rgba) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]));
    paint.anti_alias = true;
    paint
}

#[inline]
fn color_from_rgba(rgba: Rgba) -> Color {
    Color::from_rgba8(rgba[0], rgba[1], rgba[2], rgba[3])
}

#[inline]
fn with_alpha(rgb: Rgba, alpha: u8) -> Rgba {
    [rgb[0], rgb[1], rgb[2], alpha]
}

#[inline]
fn lighten_rgba(c: Rgba, delta: u8) -> Rgba {
    [
        c[0].saturating_add(delta),
        c[1].saturating_add(delta),
        c[2].saturating_add(delta),
        c[3],
    ]
}

#[inline]
fn darken_rgba(c: Rgba, delta: u8) -> Rgba {
    [
        c[0].saturating_sub(delta),
        c[1].saturating_sub(delta),
        c[2].saturating_sub(delta),
        c[3],
    ]
}

#[inline]
fn blend_rgba(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let tc = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| -> u8 {
        (f32::from(x) + (f32::from(y) - f32::from(x)) * tc)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    [
        mix(a[0], b[0]),
        mix(a[1], b[1]),
        mix(a[2], b[2]),
        mix(a[3], b[3]),
    ]
}

#[inline]
fn is_dark_coat(c: Rgba) -> bool {
    (u32::from(c[0]) * 299 + u32::from(c[1]) * 587 + u32::from(c[2]) * 114) / 1000 < 80
}

fn build_clip_mask(width: u32, height: u32, path: &Path, xf: Transform) -> Option<Mask> {
    let mut mask = Mask::new(width, height)?;
    mask.fill_path(path, FillRule::Winding, true, xf);
    Some(mask)
}

fn fill_path(pixmap: &mut Pixmap, path: &Path, rgba: Rgba, xf: Transform, mask: Option<&Mask>) {
    if rgba[3] == 0 {
        return;
    }
    let paint = paint_from_rgba(rgba);
    pixmap.fill_path(path, &paint, FillRule::Winding, xf, mask);
}

fn fill_linear_gradient_path(
    pixmap: &mut Pixmap,
    path: &Path,
    start: (f32, f32),
    end: (f32, f32),
    stops: &[(f32, Rgba)],
    xf: Transform,
    mask: Option<&Mask>,
) {
    if stops.is_empty() {
        return;
    }
    let grad_stops: Vec<GradientStop> = stops
        .iter()
        .map(|&(pos, col)| GradientStop::new(pos.clamp(0.0, 1.0), color_from_rgba(col)))
        .collect();
    // `pixmap.fill_path` transforms `paint.shader` by `xf` automatically!
    let Some(shader) = LinearGradient::new(
        Point::from_xy(start.0, start.1),
        Point::from_xy(end.0, end.1),
        grad_stops,
        SpreadMode::Pad,
        Transform::identity(),
    ) else {
        return;
    };
    let mut paint = Paint {
        shader,
        anti_alias: true,
        ..Paint::default()
    };
    let _ = &mut paint;
    pixmap.fill_path(path, &paint, FillRule::Winding, xf, mask);
}

#[allow(clippy::too_many_arguments)]
fn fill_radial_ellipse_masked(
    pixmap: &mut Pixmap,
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    inner_rgba: Rgba,
    outer_rgba: Rgba,
    xf: Transform,
    mask: Option<&Mask>,
) {
    if rx <= 0.0 || ry <= 0.0 || (inner_rgba[3] == 0 && outer_rgba[3] == 0) {
        return;
    }
    let Some(path) = build_ellipse_path(cx, cy, rx, ry) else {
        return;
    };
    let local_xf = Transform::from_row(rx, 0.0, 0.0, ry, cx, cy);
    let Some(shader) = RadialGradient::new(
        Point::from_xy(0.0, 0.0),
        0.0,
        Point::from_xy(0.0, 0.0),
        1.0,
        vec![
            GradientStop::new(0.0, color_from_rgba(inner_rgba)),
            GradientStop::new(1.0, color_from_rgba(outer_rgba)),
        ],
        SpreadMode::Pad,
        local_xf,
    ) else {
        return;
    };
    let paint = Paint {
        shader,
        anti_alias: true,
        ..Paint::default()
    };
    pixmap.fill_path(&path, &paint, FillRule::Winding, xf, mask);
}

#[allow(clippy::too_many_arguments)]
fn fill_radial_ellipse(
    pixmap: &mut Pixmap,
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    inner_rgba: Rgba,
    outer_rgba: Rgba,
    xf: Transform,
) {
    fill_radial_ellipse_masked(pixmap, cx, cy, rx, ry, inner_rgba, outer_rgba, xf, None);
}

fn stroke_path(
    pixmap: &mut Pixmap,
    path: &Path,
    rgba: Rgba,
    width: f32,
    cap: LineCap,
    xf: Transform,
    mask: Option<&Mask>,
) {
    if rgba[3] == 0 || width <= 0.0 {
        return;
    }
    let paint = paint_from_rgba(rgba);
    let stroke = Stroke {
        width,
        line_cap: cap,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };
    pixmap.stroke_path(path, &paint, &stroke, xf, mask);
}

fn draw_line_masked(
    pixmap: &mut Pixmap,
    p0: (f32, f32),
    p1: (f32, f32),
    rgba: Rgba,
    width: f32,
    xf: Transform,
    mask: Option<&Mask>,
) {
    let mut pb = PathBuilder::new();
    pb.move_to(p0.0, p0.1);
    pb.line_to(p1.0, p1.1);
    if let Some(p) = pb.finish() {
        stroke_path(pixmap, &p, rgba, width, LineCap::Round, xf, mask);
    }
}

fn draw_line(
    pixmap: &mut Pixmap,
    p0: (f32, f32),
    p1: (f32, f32),
    rgba: Rgba,
    width: f32,
    xf: Transform,
) {
    draw_line_masked(pixmap, p0, p1, rgba, width, xf, None);
}

/// Build a smooth corner-rounded convex quad `[p0, p1, p2, p3]`.
fn build_rounded_quad_path(quad: [(f32, f32); 4], radius: f32) -> Option<Path> {
    let mut pb = PathBuilder::new();
    for i in 0..4 {
        let prev = quad[(i + 3) % 4];
        let cur = quad[i];
        let next = quad[(i + 1) % 4];

        let d_in = (prev.0 - cur.0).hypot(prev.1 - cur.1);
        let d_out = (next.0 - cur.0).hypot(next.1 - cur.1);
        if d_in <= 1e-4 || d_out <= 1e-4 {
            return None;
        }
        let r_in = radius.min(d_in * 0.45);
        let r_out = radius.min(d_out * 0.45);
        let p_in = (
            cur.0 + (prev.0 - cur.0) * (r_in / d_in),
            cur.1 + (prev.1 - cur.1) * (r_in / d_in),
        );
        let p_out = (
            cur.0 + (next.0 - cur.0) * (r_out / d_out),
            cur.1 + (next.1 - cur.1) * (r_out / d_out),
        );
        if i == 0 {
            pb.move_to(p_in.0, p_in.1);
        } else {
            pb.line_to(p_in.0, p_in.1);
        }
        pb.quad_to(cur.0, cur.1, p_out.0, p_out.1);
    }
    pb.close();
    pb.finish()
}

fn build_ellipse_path(cx: f32, cy: f32, rx: f32, ry: f32) -> Option<Path> {
    if rx <= 0.0 || ry <= 0.0 {
        return None;
    }
    const KAPPA: f32 = 0.552_284_8;
    let ox = rx * KAPPA;
    let oy = ry * KAPPA;

    let mut pb = PathBuilder::new();
    pb.move_to(cx - rx, cy);
    pb.cubic_to(cx - rx, cy - oy, cx - ox, cy - ry, cx, cy - ry);
    pb.cubic_to(cx + ox, cy - ry, cx + rx, cy - oy, cx + rx, cy);
    pb.cubic_to(cx + rx, cy + oy, cx + ox, cy + ry, cx, cy + ry);
    pb.cubic_to(cx - ox, cy + ry, cx - rx, cy + oy, cx - rx, cy);
    pb.close();
    pb.finish()
}

#[allow(clippy::too_many_arguments)]
fn fill_ellipse_masked(
    pixmap: &mut Pixmap,
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    rgba: Rgba,
    xf: Transform,
    mask: Option<&Mask>,
) {
    if let Some(p) = build_ellipse_path(cx, cy, rx, ry) {
        fill_path(pixmap, &p, rgba, xf, mask);
    }
}

fn fill_ellipse(
    pixmap: &mut Pixmap,
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    rgba: Rgba,
    xf: Transform,
) {
    fill_ellipse_masked(pixmap, cx, cy, rx, ry, rgba, xf, None);
}

#[allow(clippy::too_many_arguments)]
fn stroke_ellipse(
    pixmap: &mut Pixmap,
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    stroke_rgba: Rgba,
    stroke_w: f32,
    xf: Transform,
) {
    if let Some(p) = build_ellipse_path(cx, cy, rx, ry) {
        stroke_path(pixmap, &p, stroke_rgba, stroke_w, LineCap::Round, xf, None);
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_and_stroke_ellipse(
    pixmap: &mut Pixmap,
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    fill_rgba: Rgba,
    stroke_rgba: Rgba,
    stroke_w: f32,
    xf: Transform,
) {
    if let Some(p) = build_ellipse_path(cx, cy, rx, ry) {
        fill_path(pixmap, &p, fill_rgba, xf, None);
        stroke_path(pixmap, &p, stroke_rgba, stroke_w, LineCap::Round, xf, None);
    }
}

fn fill_circle_masked(
    pixmap: &mut Pixmap,
    cx: f32,
    cy: f32,
    r: f32,
    rgba: Rgba,
    xf: Transform,
    mask: Option<&Mask>,
) {
    fill_ellipse_masked(pixmap, cx, cy, r, r, rgba, xf, mask);
}

fn fill_circle(pixmap: &mut Pixmap, cx: f32, cy: f32, r: f32, rgba: Rgba, xf: Transform) {
    fill_ellipse(pixmap, cx, cy, r, r, rgba, xf);
}

#[allow(clippy::too_many_arguments)]
fn fill_and_stroke_circle(
    pixmap: &mut Pixmap,
    cx: f32,
    cy: f32,
    r: f32,
    fill_rgba: Rgba,
    stroke_rgba: Rgba,
    stroke_w: f32,
    xf: Transform,
) {
    fill_and_stroke_ellipse(pixmap, cx, cy, r, r, fill_rgba, stroke_rgba, stroke_w, xf);
}

fn stroke_circle(
    pixmap: &mut Pixmap,
    cx: f32,
    cy: f32,
    r: f32,
    stroke_rgba: Rgba,
    stroke_w: f32,
    xf: Transform,
) {
    stroke_ellipse(pixmap, cx, cy, r, r, stroke_rgba, stroke_w, xf);
}

fn build_rounded_rect_path(rect: DesignRect, radius: f32) -> Option<Path> {
    if rect.w <= 0.0 || rect.h <= 0.0 {
        return None;
    }
    let r = radius.clamp(0.0, (rect.w.min(rect.h)) * 0.5);
    if r <= 0.01 {
        let skia_rect = tiny_skia::Rect::from_xywh(rect.x, rect.y, rect.w, rect.h)?;
        return Some(PathBuilder::from_rect(skia_rect));
    }

    const KAPPA: f32 = 0.552_284_8;
    let c = r * (1.0 - KAPPA);
    let x0 = rect.x;
    let y0 = rect.y;
    let x1 = rect.x + rect.w;
    let y1 = rect.y + rect.h;

    let mut pb = PathBuilder::new();
    pb.move_to(x0 + r, y0);
    pb.line_to(x1 - r, y0);
    pb.cubic_to(x1 - c, y0, x1, y0 + c, x1, y0 + r);
    pb.line_to(x1, y1 - r);
    pb.cubic_to(x1, y1 - c, x1 - c, y1, x1 - r, y1);
    pb.line_to(x0 + r, y1);
    pb.cubic_to(x0 + c, y1, x0, y1 - c, x0, y1 - r);
    pb.line_to(x0, y0 + r);
    pb.cubic_to(x0, y0 + c, x0 + c, y0, x0 + r, y0);
    pb.close();
    pb.finish()
}

fn fill_rounded_rect(
    pixmap: &mut Pixmap,
    rect: DesignRect,
    radius: f32,
    fill_rgba: Rgba,
    xf: Transform,
) {
    if let Some(p) = build_rounded_rect_path(rect, radius) {
        fill_path(pixmap, &p, fill_rgba, xf, None);
    }
}

fn stroke_rounded_rect(
    pixmap: &mut Pixmap,
    rect: DesignRect,
    radius: f32,
    stroke_rgba: Rgba,
    stroke_w: f32,
    xf: Transform,
) {
    if let Some(p) = build_rounded_rect_path(rect, radius) {
        stroke_path(pixmap, &p, stroke_rgba, stroke_w, LineCap::Round, xf, None);
    }
}

fn fill_and_stroke_rounded_rect(
    pixmap: &mut Pixmap,
    rect: DesignRect,
    radius: f32,
    fill_rgba: Rgba,
    stroke_rgba: Rgba,
    stroke_w: f32,
    xf: Transform,
) {
    if let Some(p) = build_rounded_rect_path(rect, radius) {
        fill_path(pixmap, &p, fill_rgba, xf, None);
        stroke_path(pixmap, &p, stroke_rgba, stroke_w, LineCap::Round, xf, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn perspective_keyboard_quad_is_narrower_at_top_wider_at_bottom_and_tilted() {
        let kb = PerspectiveQuad::keyboard_65(167.5);
        let top_w = (kb.outer[1].0 - kb.outer[0].0).hypot(kb.outer[1].1 - kb.outer[0].1);
        let bot_w = (kb.outer[2].0 - kb.outer[3].0).hypot(kb.outer[2].1 - kb.outer[3].1);
        assert!(
            bot_w > top_w + 12.0,
            "expected trapezoidal perspective (bottom {bot_w} > top {top_w} by > 12px)"
        );
        assert!(
            (kb.outer[1].1 - kb.outer[0].1).abs() > 5.0,
            "expected ~3.4 deg tilt across keyboard top edge"
        );
        assert!(kb.contains_point(164.0, 252.0));
        assert!(!kb.contains_point(164.0, 296.0));
    }

    #[test]
    fn cat_orientation_mirrors_pointer_anchor_and_places_spacebar_above_escape() {
        let kb = PerspectiveQuad::keyboard_65(167.5);
        let space = resolve_paw_key_center(kb, KeyboardOrientation::Cat, "Space");
        let esc = resolve_paw_key_center(kb, KeyboardOrientation::Cat, "Escape");
        assert!(
            space.1 < esc.1 - 20.0,
            "expected Spacebar ({space:?}) closer to cat than Esc ({esc:?}) in cat mode"
        );

        let pad = PerspectiveQuad::peripheral_pad();
        let cat_ptr = compute_pointer_anchor(pad, true, KeyboardOrientation::Cat, [0.1, 0.2]);
        let view_ptr = compute_pointer_anchor(pad, true, KeyboardOrientation::Viewer, [0.1, 0.2]);
        assert!(
            cat_ptr.0 > view_ptr.0 + 15.0 && cat_ptr.1 > view_ptr.1 + 12.0,
            "expected cat-facing Magic Trackpad touch direction to mirror 180 deg"
        );
    }

    fn eval_main_forepaws_for_pet(
        pet: &PetState,
        settings: &kurocat_core::ProfileSettings,
    ) -> (PerspectiveQuad, ForepawTarget, ForepawTarget) {
        let main_scene = MainPetScene::from_profile(pet.clone(), settings);
        let layout = SceneLayout::from_main(&main_scene);
        let kb_quad = layout.keyboard_quad.expect("desk keyboard quad");
        let mp_quad = layout.mouse_pad_quad.expect("desk mouse pad quad");
        let ptr = compute_pointer_anchor(
            mp_quad,
            main_scene.trackpad_enabled,
            layout.keyboard_orientation,
            main_scene.pet.cursor_position,
        );
        let (left_paw, right_paw) =
            compute_main_forepaw_targets(&layout, kb_quad, ptr, &main_scene.pet);
        (kb_quad, left_paw, right_paw)
    }

    #[test]
    fn screen_oriented_forepaws_never_cross_on_f_and_j_in_cat_or_viewer_mode() {
        use kurocat_core::ProfileSettings;

        // 1. Default KeyboardOrientation::Cat:
        //    "KeyJ" is on viewer-left (struck by viewer-left arm); "KeyF" is on viewer-right (struck by viewer-right arm).
        let mut cat_settings = ProfileSettings::default();
        cat_settings.set_keyboard_orientation_mode(KeyboardOrientation::Cat);
        let mut cat_pet = PetState::from_profile(&cat_settings);
        cat_pet.on_key_down("KeyF", Some(PawSide::Left));
        cat_pet.on_key_down("KeyJ", Some(PawSide::Right));
        cat_pet.tick(0.08);

        let (kb_cat, cat_left, cat_right) = eval_main_forepaws_for_pet(&cat_pet, &cat_settings);
        let cat_j_center = resolve_paw_key_center(kb_cat, KeyboardOrientation::Cat, "KeyJ");
        let cat_f_center = resolve_paw_key_center(kb_cat, KeyboardOrientation::Cat, "KeyF");
        assert!(
            cat_left.paw_pos.0 < cat_right.paw_pos.0 - 14.0,
            "Cat mode arms must not cross: viewer-left X={} vs viewer-right X={}",
            cat_left.paw_pos.0,
            cat_right.paw_pos.0
        );
        assert!((cat_left.paw_pos.0 - cat_j_center.0).abs() < 2.0);
        assert!((cat_right.paw_pos.0 - cat_f_center.0).abs() < 2.0);

        // 2. KeyboardOrientation::Viewer:
        //    "KeyF" is on viewer-left (struck by viewer-left arm); "KeyJ" is on viewer-right (struck by viewer-right arm).
        let mut viewer_settings = ProfileSettings::default();
        viewer_settings.set_keyboard_orientation_mode(KeyboardOrientation::Viewer);
        let mut viewer_pet = PetState::from_profile(&viewer_settings);
        viewer_pet.on_key_down("KeyF", Some(PawSide::Left));
        viewer_pet.on_key_down("KeyJ", Some(PawSide::Right));
        viewer_pet.tick(0.08);

        let (kb_view, view_left, view_right) =
            eval_main_forepaws_for_pet(&viewer_pet, &viewer_settings);
        let view_f_center = resolve_paw_key_center(kb_view, KeyboardOrientation::Viewer, "KeyF");
        let view_j_center = resolve_paw_key_center(kb_view, KeyboardOrientation::Viewer, "KeyJ");
        assert!(
            view_left.paw_pos.0 < view_right.paw_pos.0 - 14.0,
            "Viewer mode arms must not cross: viewer-left X={} vs viewer-right X={}",
            view_left.paw_pos.0,
            view_right.paw_pos.0
        );
        assert!((view_left.paw_pos.0 - view_f_center.0).abs() < 2.0);
        assert!((view_right.paw_pos.0 - view_j_center.0).abs() < 2.0);

        // 3. Simultaneous mouse + WASD in Cat mode keeps viewer-left arm on mouse pad and viewer-right arm on WASD
        let mut gaming_pet = PetState::from_profile(&cat_settings);
        gaming_pet.on_mouse_move(0.5, 0.5);
        gaming_pet.on_mouse_click();
        gaming_pet.on_key_down("KeyW", Some(PawSide::Left));
        gaming_pet.tick(0.08);
        let (_kb_game, game_left, game_right) =
            eval_main_forepaws_for_pet(&gaming_pet, &cat_settings);
        assert!(
            game_left.paw_pos.0 < 85.0 && game_right.paw_pos.0 > 180.0,
            "expected viewer-left arm on mouse pad ({:?}) and viewer-right arm on Cat-oriented KeyW ({:?})",
            game_left.paw_pos,
            game_right.paw_pos
        );
    }

    #[test]
    fn forepaw_tap_cycle_exhibits_crisp_raise_press_and_rebound_lift_vertical_travel() {
        use kurocat_core::ProfileSettings;

        let settings = ProfileSettings::default();
        let mut pet = PetState::from_profile(&settings);

        // Simulate a fast <30ms tap (key down + immediate key up before first 30Hz sample)
        pet.on_key_down("KeyF", Some(PawSide::Left));
        pet.on_key_up("KeyF");

        // t = 0.02s: 举手 raise wind-up above keycap while shadow stays grounded on keycap
        pet.tick(0.02);
        let (_kb, _left_02, right_raise) = eval_main_forepaws_for_pet(&pet, &settings);
        let y_raise = right_raise.paw_pos.1;
        assert!(
            right_raise.lift_frac > 0.65 && right_raise.contact_impulse == 0.0,
            "expected raised airborne paw at t=0.02s, got {right_raise:?}"
        );
        assert!(
            right_raise.shadow_pos.1 - y_raise >= 12.0,
            "expected keycap shadow ({}) to stay grounded >= 12px below raised paw ({y_raise})",
            right_raise.shadow_pos.1
        );

        // t = 0.08s: 按键 firm keycap press contact
        pet.tick(0.06);
        let (_kb, _left_08, right_press) = eval_main_forepaws_for_pet(&pet, &settings);
        let y_press = right_press.paw_pos.1;
        assert!(
            right_press.contact_impulse > 0.95 && right_press.lift_frac == 0.0,
            "expected firm keycap contact at t=0.08s, got {right_press:?}"
        );

        // t = 0.17s: 抬手 rebound lift back above keycap
        pet.tick(0.09);
        let (_kb, _left_17, right_lift) = eval_main_forepaws_for_pet(&pet, &settings);
        let y_lift = right_lift.paw_pos.1;
        assert!(
            right_lift.lift_frac > 0.55 && right_lift.contact_impulse == 0.0,
            "expected rebound lift at t=0.17s, got {right_lift:?}"
        );

        assert!(
            y_press - y_raise >= 12.0,
            "expected >= 12px downstroke travel from 举手 ({y_raise}) to 按键 ({y_press}), got {}",
            y_press - y_raise
        );
        assert!(
            y_press - y_lift >= 9.0,
            "expected >= 9px rebound lift travel from 按键 ({y_press}) to 抬手 ({y_lift}), got {}",
            y_press - y_lift
        );

        // Pure mode also exhibits crisp 举手 -> 按键 -> 抬手 vertical tap travel
        let mut pure_settings = ProfileSettings::default();
        pure_settings.set_desk_peripherals_hidden(true);
        let mut pure_pet = PetState::from_profile(&pure_settings);
        pure_pet.on_key_down("KeyJ", Some(PawSide::Right));
        pure_pet.on_key_up("KeyJ");

        pure_pet.tick(0.02);
        let pure_raise = compute_pure_main_forepaws(&SceneLayout::from_main(
            &MainPetScene::from_profile(pure_pet.clone(), &pure_settings),
        ))
        .0
        .paw_pos
        .1;

        pure_pet.tick(0.06);
        let pure_press = compute_pure_main_forepaws(&SceneLayout::from_main(
            &MainPetScene::from_profile(pure_pet.clone(), &pure_settings),
        ))
        .0
        .paw_pos
        .1;

        pure_pet.tick(0.09);
        let pure_lift = compute_pure_main_forepaws(&SceneLayout::from_main(
            &MainPetScene::from_profile(pure_pet.clone(), &pure_settings),
        ))
        .0
        .paw_pos
        .1;

        assert!(
            pure_press - pure_raise >= 9.0 && pure_press - pure_lift >= 8.0,
            "expected crisp pure-mode tap travel: raise={pure_raise}, press={pure_press}, lift={pure_lift}"
        );
    }
}
