//! Procedural 2D KuroCat, desk peripherals, companion props, bubbles, and `Guest Typing Feedback`
//! driven by [`CatPose`] (ADR 0008) and rendered cleanly at arbitrary fractional scales with `tiny-skia`.

use std::collections::BTreeSet;
use std::f32::consts::{PI, TAU};

use kurocat_core::animation::GUEST_TYPING_BADGE_DURATION_SECS;
use kurocat_core::{
    BreedPalette, BreedPattern, CatPose, CollarColor, CompanionProp, FloatingKeyBubble,
    GuestPetState, PawSide, PetExpression, PetState, Rgba, SpeechBubble, CANONICAL_CAT_HEIGHT,
    CANONICAL_CAT_TOP_Y,
};
use tiny_skia::{
    Color, FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, Stroke, Transform,
};

use crate::hit_mask::AnalyticPrimitive;
use crate::renderer::{
    GuestPetScene, GuestTypingExt, HitZone, InlineChatCompose, LogicalRect, MainPetScene,
    RenderScene,
};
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

#[derive(Debug, Clone, Copy)]
struct EarGeom {
    side_sign: f32,
    base_outer: (f32, f32),
    tip: (f32, f32),
    base_inner: (f32, f32),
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
    keyboard_rect: Option<DesignRect>,
    mouse_pad_rect: Option<DesignRect>,
    name_tag_rect: Option<DesignRect>,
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
        let (keyboard_rect, mouse_pad_rect) = if main.desk_peripherals_hidden {
            (None, None)
        } else {
            (
                Some(DesignRect::new(84.0, 222.0, 164.0, 54.0)),
                Some(DesignRect::new(22.0, 226.0, 56.0, 50.0)),
            )
        };
        let name_tag_rect = if main.inline_chat.is_none() {
            main.name_tag
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|label| default_name_tag_rect(cat_cx, label))
        } else {
            None
        };
        Self::build(
            cat_cx,
            pose,
            palette,
            main.collar_color,
            keyboard_rect,
            mouse_pad_rect,
            name_tag_rect,
        )
    }

    fn from_guest(guest_scene: &GuestPetScene) -> Self {
        let guest = &guest_scene.guest;
        let palette = guest.palette();
        let pose = guest.pose();
        let cat_cx = 157.5;
        let keyboard_rect = if guest.prop == CompanionProp::Keyboard {
            Some(DesignRect::new(75.5, 222.0, 164.0, 54.0))
        } else {
            None
        };
        let name_tag_rect = if guest_scene.inline_chat.is_none() && guest_scene.show_name_tag {
            let trimmed = guest.nick.trim();
            if !trimmed.is_empty() {
                Some(default_name_tag_rect(cat_cx, trimmed))
            } else {
                None
            }
        } else {
            None
        };
        Self::build(
            cat_cx,
            pose,
            palette,
            guest.collar_color,
            keyboard_rect,
            None,
            name_tag_rect,
        )
    }

    fn build(
        cat_cx: f32,
        pose: CatPose,
        palette: BreedPalette,
        collar_color: CollarColor,
        keyboard_rect: Option<DesignRect>,
        mouse_pad_rect: Option<DesignRect>,
        name_tag_rect: Option<DesignRect>,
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

        let parallax_x = pose.face_turn_x * 7.2;
        let parallax_y = pose.face_turn_y * 3.0 - pose.chin_lift * 4.5;
        let parallax = (parallax_x, parallax_y);

        let nose_center = pose.rotate_around_head(head_center, parallax_x, 12.2 + parallax_y);
        let chin_center =
            pose.rotate_around_head(head_center, parallax_x * 0.72, 31.0 + parallax_y * 0.6);
        let head_zone_center = pose.rotate_around_head(head_center, 0.0, -11.5);

        let ears = [
            compute_ear_geom(&pose, head_center, -1.0, width_scale),
            compute_ear_geom(&pose, head_center, 1.0, width_scale),
        ];

        let sc = pose.scruff_amount.clamp(0.0, 1.0);
        let foot_drop = sc * 6.5;
        let foot_sway = sc * pose.scruff_swing * 7.0;
        let hind_paws = [
            (base_pt.0 - 34.0 + foot_sway, base_pt.1 - 5.0 + foot_drop),
            (base_pt.0 + 34.0 + foot_sway, base_pt.1 - 5.0 + foot_drop),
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

        let tail_bezier = pose.tail_bezier_in(cat_cx, CANONICAL_CAT_TOP_Y, CANONICAL_CAT_HEIGHT);

        Self {
            cat_cx,
            width_scale,
            pose,
            palette,
            collar_color,
            head_center,
            crown_pt,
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
            keyboard_rect,
            mouse_pad_rect,
            name_tag_rect,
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

    /// Cozy resting forepaw anchor folded neatly against the lower chest (well above keyboard/mouse).
    #[inline]
    fn tucked_chest_paw(&self, side_sign: f32) -> (f32, f32) {
        let chest_fold =
            self.pose
                .spine_point_in(0.74, self.cat_cx, CANONICAL_CAT_TOP_Y, CANONICAL_CAT_HEIGHT);
        (chest_fold.0 + side_sign * 16.5, chest_fold.1)
    }

    /// Adaptively apply loaf tuck or scruff dangle to a desk/prop forepaw target.
    fn adjust_paw_for_pose(&self, raw_target: (f32, f32), side_sign: f32) -> (f32, f32) {
        let mut target = raw_target;

        // Deep-sleep loaf tucks forepaws cozily near the lower chest
        let sl = self.pose.sleep_amount.clamp(0.0, 1.0);
        if sl > 0.01 {
            let loaf_pt = (self.base_pt.0 + side_sign * 18.0, self.base_pt.1 - 7.0);
            target = (
                target.0 + (loaf_pt.0 - target.0) * sl,
                target.1 + (loaf_pt.1 - target.1) * sl,
            );
        }

        // Scruff-drag dangles forepaws limply beneath the chest with pendulum inertia
        let dg = self.pose.paws_dangling.clamp(0.0, 1.0);
        if dg > 0.01 {
            let chest = self.pose.spine_point_in(
                0.74,
                self.cat_cx,
                CANONICAL_CAT_TOP_Y,
                CANONICAL_CAT_HEIGHT,
            );
            let sw = self.pose.scruff_swing.clamp(-1.8, 1.8);
            let dangle_pt = (
                chest.0 + side_sign * 18.5 + sw * 8.5,
                chest.1 + 19.0 - side_sign * sw * 1.8,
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
    side_sign: f32,
    width_scale: f32,
) -> EarGeom {
    // 2.5D head-turn parallax shifts ears slightly opposite to facial front
    let ear_px = -pose.face_turn_x * 2.6;
    let asym = (1.0 - side_sign * pose.face_turn_x * 0.07) * width_scale;

    let perk = pose.ear_perk;
    let airplane_drop = (-perk).max(0.0) * 8.5;
    let airplane_spread = (-perk).max(0.0) * 5.2;
    let perk_lift = perk.max(0.0) * 4.5;

    let twitch = if side_sign < 0.0 {
        pose.ear_twitch_left
    } else {
        pose.ear_twitch_right
    };
    let twitch_ang = side_sign * (twitch * PI).sin() * 0.24;

    let bo_local = (side_sign * 46.2 * asym + ear_px, -10.0);
    let bi_local = (side_sign * 12.5 * asym + ear_px, -29.0);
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

    let tip_raw = (
        side_sign * (38.2 * asym + airplane_spread) + ear_px,
        -53.2 - perk_lift + airplane_drop,
    );
    let tip_local = rot_twitch(tip_raw);

    let io_local = (side_sign * 40.4 * asym + ear_px, -15.2);
    let ib_local = (side_sign * 19.5 * asym + ear_px, -27.0);
    let it_local = rot_twitch((
        side_sign * (36.2 * asym + airplane_spread * 0.85) + ear_px,
        -44.4 - perk_lift * 0.85 + airplane_drop * 0.85,
    ));

    EarGeom {
        side_sign,
        base_outer: pose.rotate_around_head(head_center, bo_local.0, bo_local.1),
        tip: pose.rotate_around_head(head_center, tip_local.0, tip_local.1),
        base_inner: pose.rotate_around_head(head_center, bi_local.0, bi_local.1),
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

    if let Some(tag_rect) = layout.name_tag_rect {
        if tag_rect.contains(dx, dy) {
            return HitZone::NameTag;
        }
    }

    if let Some(kb) = layout.keyboard_rect {
        if kb.contains(dx, dy) {
            return HitZone::Keyboard;
        }
    }
    if let Some(mp) = layout.mouse_pad_rect {
        if mp.contains(dx, dy) {
            return HitZone::Keyboard;
        }
    }

    // 1. Nose boop zone (rotated with head_tilt)
    if point_in_rotated_ellipse(
        (dx, dy),
        layout.nose_center,
        15.8,
        12.2,
        layout.pose.head_tilt,
    ) {
        return HitZone::Nose;
    }

    // 2. Chin scratch zone below mouth (rotated with head_tilt)
    if point_in_rotated_ellipse(
        (dx, dy),
        layout.chin_center,
        24.5,
        11.0,
        layout.pose.head_tilt,
    ) {
        return HitZone::Chin;
    }

    // 3. Visible outer tail shaft & tip
    let hip_right_x = layout.right_pts[7].0 - 12.0;
    if dx > hip_right_x && distance_to_cubic_bezier(dx, dy, layout.tail_bezier) <= 13.0 {
        return HitZone::Tail;
    }

    // 4. Head & ears zone (forehead, cheeks above jaw, and both live ear triangles)
    if point_in_cat_head(&layout, dx, dy) {
        return HitZone::Head;
    }

    // 5. Continuous mochi torso, forelimbs & hind paws
    if point_in_cat_torso(&layout, dx, dy) || in_forelimbs(&layout, dx, dy) {
        return HitZone::Body;
    }

    // Fallback inner tail check
    if distance_to_cubic_bezier(dx, dy, layout.tail_bezier) <= 13.0 {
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
    if point_in_triangle((dx, dy), layout.ears[0].triangle())
        || point_in_triangle((dx, dy), layout.ears[1].triangle())
    {
        return true;
    }
    if point_in_rotated_ellipse(
        (dx, dy),
        layout.head_zone_center,
        50.5 * layout.width_scale,
        29.5,
        layout.pose.head_tilt,
    ) {
        return true;
    }
    point_in_rotated_ellipse(
        (dx, dy),
        layout.head_center,
        52.5 * layout.width_scale,
        36.0,
        layout.pose.head_tilt,
    )
}

fn point_in_cat_torso(layout: &SceneLayout, dx: f32, dy: f32) -> bool {
    for &(fx, fy) in &layout.hind_paws {
        let ux = (dx - fx) / 15.5;
        let uy = (dy - fy) / 10.8;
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
    let (left_paw, right_paw) = if let (Some(kb_rect), Some(mp_rect)) =
        (layout.keyboard_rect, layout.mouse_pad_rect)
    {
        let ptr = compute_pointer_anchor(mp_rect, main.trackpad_enabled, main.pet.cursor_position);
        let (l_pt, _, r_pt, _) = compute_main_forepaw_targets(layout, kb_rect, ptr, &main.pet);
        (l_pt, r_pt)
    } else {
        let (l_pt, _, r_pt, _) = compute_pure_main_forepaws(layout);
        (l_pt, r_pt)
    };

    dist_sq_to_segment((dx, dy), layout.left_shoulder, left_paw) <= 11.5 * 11.5
        || dist_sq_to_segment((dx, dy), layout.right_shoulder, right_paw) <= 11.5 * 11.5
}

fn compute_guest_forepaws(
    layout: &SceneLayout,
    guest: &GuestPetState,
) -> ((f32, f32), f32, (f32, f32), f32) {
    let cx = layout.cat_cx;
    match guest.prop {
        CompanionProp::Pure => {
            let tucked_l = layout.tucked_chest_paw(-1.0);
            let tucked_r = layout.tucked_chest_paw(1.0);
            let pure_alpha = guest.pure_tap_alpha();
            let reach = (pure_alpha * PI * 0.5).sin();
            let (raw_l, l_pulse, raw_r, r_pulse) = if pure_alpha > 0.0 {
                match guest.pure_paw_side {
                    PawSide::Left => (
                        (tucked_l.0 - 2.5 * reach, tucked_l.1 + 20.0 * reach),
                        pure_alpha,
                        tucked_r,
                        0.0,
                    ),
                    PawSide::Right => (
                        tucked_l,
                        0.0,
                        (tucked_r.0 + 2.5 * reach, tucked_r.1 + 20.0 * reach),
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
            let kb_rect = layout
                .keyboard_rect
                .unwrap_or(DesignRect::new(75.5, 222.0, 164.0, 54.0));
            let badge_alpha = if guest.show_guest_typing {
                guest.typing_badge_alpha()
            } else {
                0.0
            };
            let reach = badge_alpha * badge_alpha * (3.0 - 2.0 * badge_alpha);
            let bob = if badge_alpha > 0.0 {
                (guest.typing_badge_timer_secs * 18.0).sin() * 2.6
            } else {
                0.0
            };
            let tucked_l = layout.tucked_chest_paw(-1.0);
            let tucked_r = layout.tucked_chest_paw(1.0);
            let active_l = (cx - 24.0, kb_rect.y + 16.0 + bob.max(0.0));
            let active_r = (cx + 24.0, kb_rect.y + 16.0 + (-bob).max(0.0));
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
            layout.adjust_paw_for_pose((cx - 24.0, 224.0), -1.0),
            0.0,
            layout.adjust_paw_for_pose((cx + 24.0, 224.0), 1.0),
            0.0,
        ),
        CompanionProp::Cafe => (
            layout.adjust_paw_for_pose((cx - 22.0, 220.0), -1.0),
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
            layout.face_pt(sign * 38.5, 11.2),
            layout.face_pt(sign * 54.8, 8.4),
        ),
        (
            layout.face_pt(sign * 38.5, 15.8),
            layout.face_pt(sign * 54.2, 18.0),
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

    // 1. Continuous deformed mochi head+torso slices (crown + 11 overlapping horizontal capsules + base)
    emit(AnalyticPrimitive::Ellipse {
        cx: layout.crown_pt.0,
        cy: layout.crown_pt.1 + 2.5,
        rx: 33.5 * layout.width_scale,
        ry: 11.0,
    });
    for i in 0..11 {
        let lp = layout.left_pts[i];
        let rp = layout.right_pts[i];
        let dx = rp.0 - lp.0;
        let dy = rp.1 - lp.1;
        let len = dx.hypot(dy).max(1.0);
        let inset = 7.5_f32.min(len * 0.35);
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
        cy: layout.base_pt.1 - 2.0,
        rx: 35.0,
        ry: 8.5,
    });

    // 2. Live dynamic ears, cheek whiskers, and hind paws
    for ear in &layout.ears {
        emit(AnalyticPrimitive::Triangle {
            pts: ear.triangle(),
        });
        emit(AnalyticPrimitive::Capsule {
            a: ear.base_outer,
            b: ear.tip,
            radius: 4.2,
        });
        emit(AnalyticPrimitive::Capsule {
            a: ear.tip,
            b: ear.base_inner,
            radius: 3.6,
        });
    }
    for &sign in &[-1.0_f32, 1.0] {
        for (wa, wb) in whisker_segments(&layout, sign) {
            emit(AnalyticPrimitive::Capsule {
                a: wa,
                b: wb,
                radius: 1.8,
            });
        }
    }
    for &(fx, fy) in &layout.hind_paws {
        emit(AnalyticPrimitive::Ellipse {
            cx: fx,
            cy: fy,
            rx: 15.8,
            ry: 11.2,
        });
    }

    // Optional collar bell
    if layout.collar_color != CollarColor::None {
        let neck = pose.spine_point_in(
            0.39,
            layout.cat_cx,
            CANONICAL_CAT_TOP_Y,
            CANONICAL_CAT_HEIGHT,
        );
        emit(AnalyticPrimitive::Ellipse {
            cx: neck.0,
            cy: neck.1 + 5.0,
            rx: 7.0,
            ry: 7.0,
        });
    }

    // 3. Multi-mode cubic-Bezier tail
    const TAIL_CAPSULES: usize = 6;
    let mut prev_tail = layout.tail_bezier[0];
    for i in 1..=TAIL_CAPSULES {
        let cur_tail = eval_cubic(layout.tail_bezier, (i as f32) / (TAIL_CAPSULES as f32));
        emit(AnalyticPrimitive::Capsule {
            a: prev_tail,
            b: cur_tail,
            radius: 8.3,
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
        let z_anchor = layout.head_pt(46.0, -27.0);
        emit(AnalyticPrimitive::RoundedRect {
            rect: DesignRect::new(z_anchor.0 - 8.0, z_anchor.1 - 11.0, 22.0, 22.0),
            radius: 3.0,
        });
    }
    if pose.dizzy_amount > 0.08 {
        let halo = layout.head_pt(0.0, -43.0);
        emit(AnalyticPrimitive::Ellipse {
            cx: halo.0,
            cy: halo.1,
            rx: 34.0,
            ry: 11.0,
        });
    }
    if pose.chin_scratch_amount > 0.10 || pose.head_pet_amount > 0.10 {
        for &sign in &[-1.0_f32, 1.0] {
            let hp = layout.head_pt(sign * 47.0, -19.0);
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
            let (left_target, left_impulse, right_target, right_impulse) =
                if let (Some(kb_rect), Some(mp_rect)) =
                    (layout.keyboard_rect, layout.mouse_pad_rect)
                {
                    emit(AnalyticPrimitive::RoundedRect {
                        rect: DesignRect::new(
                            kb_rect.x - 0.9,
                            kb_rect.y - 0.9,
                            kb_rect.w + 1.8,
                            kb_rect.h + 3.4,
                        ),
                        radius: 7.5,
                    });
                    emit(AnalyticPrimitive::RoundedRect {
                        rect: DesignRect::new(
                            mp_rect.x - 0.9,
                            mp_rect.y - 0.9,
                            mp_rect.w + 1.8,
                            mp_rect.h + 1.8,
                        ),
                        radius: 7.5,
                    });

                    let pointer_anchor =
                        compute_pointer_anchor(mp_rect, main.trackpad_enabled, pet.cursor_position);
                    compute_main_forepaw_targets(&layout, kb_rect, pointer_anchor, pet)
                } else {
                    compute_pure_main_forepaws(&layout)
                };

            emit_arm_and_paw_analytic(
                &mut emit,
                layout.left_shoulder,
                left_target,
                left_impulse,
                -1.0,
            );
            emit_arm_and_paw_analytic(
                &mut emit,
                layout.right_shoulder,
                right_target,
                right_impulse,
                1.0,
            );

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
            } else if let Some(tag_rect) = layout.name_tag_rect {
                emit_inflated_pill(&mut emit, tag_rect, 0.8, 10.0);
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
                    let kb_rect = layout
                        .keyboard_rect
                        .unwrap_or(DesignRect::new(75.5, 222.0, 164.0, 54.0));
                    emit(AnalyticPrimitive::RoundedRect {
                        rect: DesignRect::new(
                            kb_rect.x - 0.9,
                            kb_rect.y - 0.9,
                            kb_rect.w + 1.8,
                            kb_rect.h + 3.4,
                        ),
                        radius: 7.5,
                    });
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
            emit_arm_and_paw_analytic(&mut emit, layout.left_shoulder, l_pt, l_pulse, -1.0);
            emit_arm_and_paw_analytic(&mut emit, layout.right_shoulder, r_pt, r_pulse, 1.0);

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
            } else if let Some(tag_rect) = layout.name_tag_rect {
                emit_inflated_pill(&mut emit, tag_rect, 0.8, 10.0);
            }
        }
    }
}

fn compute_pure_main_forepaws(layout: &SceneLayout) -> ((f32, f32), f32, (f32, f32), f32) {
    let pose = &layout.pose;
    let left_reach = pose.left_paw_reach.clamp(0.0, 1.0);
    let right_reach = pose.right_paw_reach.clamp(0.0, 1.0);
    let mouse_reach = pose.mouse_paw_reach.clamp(0.0, 1.0);

    let ext_left = left_reach.max(mouse_reach);
    let kb_weight = if left_reach <= 0.001 {
        0.0
    } else if mouse_reach <= 0.001 {
        1.0
    } else {
        (left_reach / (left_reach + mouse_reach * (1.0 - left_reach))).clamp(0.0, 1.0)
    };
    let pure_mouse_pt = (layout.cat_cx - 24.0, 206.0 + pose.mouse_click_impulse * 5.0);
    let pure_left_key_pt = (layout.cat_cx - 20.0, 207.0 + pose.left_paw_strike * 5.0);
    let active_left = (
        pure_mouse_pt.0 + (pure_left_key_pt.0 - pure_mouse_pt.0) * kb_weight,
        pure_mouse_pt.1 + (pure_left_key_pt.1 - pure_mouse_pt.1) * kb_weight,
    );
    let tucked_left = layout.tucked_chest_paw(-1.0);
    let raw_left = (
        tucked_left.0 + (active_left.0 - tucked_left.0) * ext_left,
        tucked_left.1 + (active_left.1 - tucked_left.1) * ext_left,
    );

    let pure_right_key_pt = (layout.cat_cx + 20.0, 207.0 + pose.right_paw_strike * 5.0);
    let tucked_right = layout.tucked_chest_paw(1.0);
    let raw_right = (
        tucked_right.0 + (pure_right_key_pt.0 - tucked_right.0) * right_reach,
        tucked_right.1 + (pure_right_key_pt.1 - tucked_right.1) * right_reach,
    );

    let left_impulse = pose.left_paw_strike.max(pose.mouse_click_impulse);
    let right_impulse = pose.right_paw_strike;
    (
        layout.adjust_paw_for_pose(raw_left, -1.0),
        left_impulse,
        layout.adjust_paw_for_pose(raw_right, 1.0),
        right_impulse,
    )
}

fn compute_pointer_anchor(
    pad_rect: DesignRect,
    trackpad_enabled: bool,
    cursor_pos: [f32; 2],
) -> (f32, f32) {
    let ux = cursor_pos[0].clamp(0.0, 1.0);
    let uy = cursor_pos[1].clamp(0.0, 1.0);
    let pad_cx = pad_rect.x + pad_rect.w * 0.5;
    let pad_cy = pad_rect.y + pad_rect.h * 0.5;
    if trackpad_enabled {
        (pad_cx + (ux - 0.5) * 28.0, pad_cy + (uy - 0.5) * 24.0)
    } else {
        (pad_cx + (ux - 0.5) * 20.0, pad_cy + (uy - 0.5) * 16.0 - 2.0)
    }
}

fn key_slot_center(rect: DesignRect, (r, c): (usize, usize)) -> (f32, f32) {
    let pad_x = 5.5;
    let pad_y = 5.0;
    let inner_w = rect.w - pad_x * 2.0;
    let inner_h = rect.h - pad_y * 2.0;
    let gap = 1.6_f32;
    let row_h = (inner_h - gap * 4.0) / 5.0;
    let unit_w = (inner_w - gap * 14.0) / 15.0;
    let ky0 = rect.y + pad_y + (r.min(4) as f32) * (row_h + gap);
    let cy = ky0 + row_h * 0.5;
    if r < 4 {
        let kx0 = rect.x + pad_x + (c.min(14) as f32) * (unit_w + gap);
        (kx0 + unit_w * 0.5, cy)
    } else {
        let (start_c, span_cols) = if (3..9).contains(&c) {
            (3, 6)
        } else {
            (c.min(14), 1)
        };
        let kx0 = rect.x + pad_x + (start_c as f32) * (unit_w + gap);
        let kw = (span_cols as f32) * unit_w + ((span_cols - 1) as f32) * gap;
        (kx0 + kw * 0.5, cy)
    }
}

fn compute_main_forepaw_targets(
    layout: &SceneLayout,
    kb_rect: DesignRect,
    pointer_anchor: (f32, f32),
    pet: &PetState,
) -> ((f32, f32), f32, (f32, f32), f32) {
    let pose = &layout.pose;
    let left_strike_u = pose.left_paw_strike;
    let right_strike_u = pose.right_paw_strike;
    let left_reach = pose.left_paw_reach.clamp(0.0, 1.0);
    let right_reach = pose.right_paw_reach.clamp(0.0, 1.0);
    let mouse_reach = pose.mouse_paw_reach.clamp(0.0, 1.0);

    let (first_left, first_any, last_right, last_any) =
        analytic_pressed_key_anchors(kb_rect, &pet.pressed_keys);

    let left_base_key = first_left
        .or(if left_strike_u > 0.02 {
            first_any
        } else {
            None
        })
        .or_else(|| {
            pet.last_left_key_id
                .as_deref()
                .map(|k| key_slot_center(kb_rect, resolve_65_key_slot(k)))
        })
        .unwrap_or((kb_rect.x + kb_rect.w * 0.30, kb_rect.y + kb_rect.h * 0.52));
    let left_pressing = left_strike_u > 0.02 || first_left.is_some();
    let left_key_pt = (
        left_base_key.0,
        left_base_key.1
            + if left_pressing {
                left_strike_u * 1.8
            } else {
                -2.5
            },
    );

    let right_base_key = last_right
        .or(if right_strike_u > 0.02 {
            last_any
        } else {
            None
        })
        .or_else(|| {
            pet.last_right_key_id
                .as_deref()
                .map(|k| key_slot_center(kb_rect, resolve_65_key_slot(k)))
        })
        .unwrap_or((kb_rect.x + kb_rect.w * 0.68, kb_rect.y + kb_rect.h * 0.52));
    let right_pressing = right_strike_u > 0.02 || last_right.is_some();
    let right_key_pt = (
        right_base_key.0,
        right_base_key.1
            + if right_pressing {
                right_strike_u * 1.8
            } else {
                -2.5
            },
    );

    let mouse_pt = (
        pointer_anchor.0,
        pointer_anchor.1 + pose.mouse_click_impulse * 4.2,
    );

    let ext_left = left_reach.max(mouse_reach);
    let kb_weight = if left_reach <= 0.001 {
        0.0
    } else if mouse_reach <= 0.001 {
        1.0
    } else {
        (left_reach / (left_reach + mouse_reach * (1.0 - left_reach))).clamp(0.0, 1.0)
    };
    let active_left = (
        mouse_pt.0 + (left_key_pt.0 - mouse_pt.0) * kb_weight,
        mouse_pt.1 + (left_key_pt.1 - mouse_pt.1) * kb_weight,
    );
    let tucked_left = layout.tucked_chest_paw(-1.0);
    let raw_left = (
        tucked_left.0 + (active_left.0 - tucked_left.0) * ext_left,
        tucked_left.1 + (active_left.1 - tucked_left.1) * ext_left
            - 5.0 * ext_left * (1.0 - ext_left),
    );

    let ext_right = right_reach;
    let tucked_right = layout.tucked_chest_paw(1.0);
    let raw_right = (
        tucked_right.0 + (right_key_pt.0 - tucked_right.0) * ext_right,
        tucked_right.1 + (right_key_pt.1 - tucked_right.1) * ext_right
            - 5.0 * ext_right * (1.0 - ext_right),
    );

    (
        layout.adjust_paw_for_pose(raw_left, -1.0),
        left_strike_u.max(pose.mouse_click_impulse),
        layout.adjust_paw_for_pose(raw_right, 1.0),
        right_strike_u,
    )
}

#[allow(clippy::type_complexity)]
fn analytic_pressed_key_anchors(
    rect: DesignRect,
    pressed_keys: &BTreeSet<String>,
) -> (
    Option<(f32, f32)>,
    Option<(f32, f32)>,
    Option<(f32, f32)>,
    Option<(f32, f32)>,
) {
    if pressed_keys.is_empty() {
        return (None, None, None, None);
    }
    let mut active_slots = BTreeSet::new();
    for key_id in pressed_keys {
        active_slots.insert(resolve_65_key_slot(key_id));
    }

    let pad_x = 5.5;
    let pad_y = 5.0;
    let inner_w = rect.w - pad_x * 2.0;
    let inner_h = rect.h - pad_y * 2.0;
    let gap = 1.6_f32;
    let row_h = (inner_h - gap * 4.0) / 5.0;
    let unit_w = (inner_w - gap * 14.0) / 15.0;

    let mut first_left = None;
    let mut first_any = None;
    let mut last_right = None;
    let mut last_any = None;

    let mut record = |cx: f32, cy: f32, is_left: bool| {
        if first_any.is_none() {
            first_any = Some((cx, cy));
        }
        last_any = Some((cx, cy));
        if is_left && first_left.is_none() {
            first_left = Some((cx, cy));
        }
        if !is_left {
            last_right = Some((cx, cy));
        }
    };

    for &(r, c) in &active_slots {
        let ky0 = rect.y + pad_y + (r as f32) * (row_h + gap);
        let cy = ky0 + row_h * 0.5;
        if r < 4 {
            let kx0 = rect.x + pad_x + (c as f32) * (unit_w + gap);
            record(kx0 + unit_w * 0.5, cy, c < 7);
        } else {
            let (start_c, span_cols) = if (3..9).contains(&c) { (3, 6) } else { (c, 1) };
            let kx0 = rect.x + pad_x + (start_c as f32) * (unit_w + gap);
            let kw = (span_cols as f32) * unit_w + ((span_cols - 1) as f32) * gap;
            record(kx0 + kw * 0.5, cy, start_c < 7);
        }
    }

    (first_left, first_any, last_right, last_any)
}

fn emit_arm_and_paw_analytic(
    emit: &mut impl FnMut(AnalyticPrimitive),
    shoulder: (f32, f32),
    paw_pos: (f32, f32),
    strike_impulse: f32,
    side_sign: f32,
) {
    let dx = paw_pos.0 - shoulder.0;
    let dy = paw_pos.1 - shoulder.1;
    let len = dx.hypot(dy).max(1.0);
    let tuck_u = ((50.0 - len) / 22.0).clamp(0.0, 1.0);
    let bow = (len * 0.065 + tuck_u * 2.2).min(6.0);
    let mid = (
        (shoulder.0 + paw_pos.0) * 0.5 + side_sign * bow,
        (shoulder.1 + paw_pos.1) * 0.5 - (2.0 - tuck_u * 0.8),
    );
    emit(AnalyticPrimitive::Capsule {
        a: shoulder,
        b: mid,
        radius: 12.8,
    });
    emit(AnalyticPrimitive::Capsule {
        a: mid,
        b: paw_pos,
        radius: 10.8,
    });

    if strike_impulse > 0.12 {
        let ring_r = 13.0 + (1.0 - strike_impulse) * 7.5;
        emit(AnalyticPrimitive::Ellipse {
            cx: paw_pos.0,
            cy: paw_pos.1,
            rx: ring_r,
            ry: ring_r,
        });
    } else {
        emit(AnalyticPrimitive::Ellipse {
            cx: paw_pos.0,
            cy: paw_pos.1,
            rx: 12.6,
            ry: 12.2,
        });
    }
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

/// Top-level scene renderer painting `RenderScene` into a cleared `tiny_skia::Pixmap`.
pub(crate) fn draw_scene(
    pixmap: &mut Pixmap,
    text_engine: &mut TextEngine,
    scene: &RenderScene,
    logical_w: f32,
    logical_h: f32,
) {
    let vp = ViewportTransform::new(logical_w, logical_h, pixmap.width(), pixmap.height());
    let layout = SceneLayout::from_scene(scene);

    match scene {
        RenderScene::Main(main) => draw_main_scene(pixmap, text_engine, main, &layout, &vp),
        RenderScene::Guest(guest) => draw_guest_scene(pixmap, text_engine, guest, &layout, &vp),
    }
}

fn draw_main_scene(
    pixmap: &mut Pixmap,
    text_engine: &mut TextEngine,
    main: &MainPetScene,
    layout: &SceneLayout,
    vp: &ViewportTransform,
) {
    let pet = &main.pet;
    let palette = &layout.palette;
    let xf = vp.skia_transform();

    // 1. Multi-mode cubic-Bezier tail behind torso
    draw_tail(
        pixmap,
        palette,
        layout.tail_bezier,
        layout.pose.tail_yowl_amount,
        xf,
    );

    // 2. Continuous mochi head+torso silhouette, dynamic ears, 8-breed coat markings & optional collarColor
    draw_mochi_cat_body(pixmap, layout, xf);

    // 3. Expressive goofy-cute face (2.5D parallax, gaze, dizzy spirals, 5-zone micro-expressions)
    draw_cat_face(pixmap, layout, xf);

    // 4. Desk 65% compact keyboard + mouse/trackpad (or natural resting paws in pure mode)
    if let (Some(kb_rect), Some(mp_rect)) = (layout.keyboard_rect, layout.mouse_pad_rect) {
        draw_compact_65_keyboard(
            pixmap,
            palette,
            kb_rect,
            main.white_keyboard,
            &pet.pressed_keys,
            false,
            xf,
        );
        let pointer_anchor = draw_mouse_or_trackpad(
            pixmap,
            palette,
            mp_rect,
            main.white_keyboard,
            main.trackpad_enabled,
            pet.cursor_position,
            layout.pose.mouse_click_impulse,
            xf,
        );

        // 5. Tapered plush forelimbs tucked at chest when idle or reaching onto peripherals
        draw_main_forepaws(pixmap, layout, kb_rect, pointer_anchor, pet, xf);
    } else {
        let (left_target, left_impulse, right_target, right_impulse) =
            compute_pure_main_forepaws(layout);
        draw_tapered_plush_arm(
            pixmap,
            palette,
            layout.left_shoulder,
            left_target,
            left_impulse,
            -1.0,
            xf,
        );
        draw_tapered_plush_arm(
            pixmap,
            palette,
            layout.right_shoulder,
            right_target,
            right_impulse,
            1.0,
            xf,
        );
    }

    // 5b. Optional rising/fading floating keycap pop-up bubbles (`showKeyBubbles`)
    if main.show_key_bubbles && !pet.key_bubbles.is_empty() {
        draw_floating_key_bubbles(pixmap, text_engine, &pet.key_bubbles, palette, vp);
    }

    // 6. Optional speech bubble above crown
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
    }

    // 7. Optional name tag or inline-chat composer bar
    if let Some(compose) = &main.inline_chat {
        draw_inline_chat_overlay(pixmap, text_engine, compose, palette, vp);
    } else if let Some(label) = main
        .name_tag
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        draw_name_tag_pill(pixmap, text_engine, label, layout.cat_cx, palette, vp);
    }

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

    // 1. Background stage prop under seated guest cat (Cushion / Scratcher)
    draw_guest_under_prop(pixmap, palette, layout.cat_cx, guest.prop, xf);

    // 2. Multi-mode cubic-Bezier tail behind torso
    draw_tail(
        pixmap,
        palette,
        layout.tail_bezier,
        layout.pose.tail_yowl_amount,
        xf,
    );

    // 3. Continuous mochi head+torso silhouette, dynamic ears, breed markings & optional collar
    draw_mochi_cat_body(pixmap, layout, xf);

    // 4. Expressive guest face
    draw_cat_face(pixmap, layout, xf);

    // 5. Foreground companion prop (Keyboard / Book / Cafe) & tapered plush forelimbs
    draw_guest_foreground_prop_and_paws(pixmap, layout, guest, guest_scene.white_keyboard, xf);

    // 6. Local-only Guest Typing Feedback badge (#vg-typing-badge style)
    let badge_alpha = guest.typing_badge_alpha();
    if guest.show_guest_typing && badge_alpha > 0.0 {
        draw_guest_typing_badge(
            pixmap,
            TYPING_BADGE_DESIGN_RECT,
            badge_alpha,
            guest.typing_badge_timer_secs,
            xf,
        );
    }

    // 7. Optional visiting friend chat bubble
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
    }

    // 8. Optional inline-chat composer or friend nickname pill
    if let Some(compose) = &guest_scene.inline_chat {
        draw_inline_chat_overlay(pixmap, text_engine, compose, palette, vp);
    } else if guest_scene.show_name_tag && !guest.nick.trim().is_empty() {
        draw_name_tag_pill(
            pixmap,
            text_engine,
            guest.nick.trim(),
            layout.cat_cx,
            palette,
            vp,
        );
    }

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

// ---------------------------------------------------------------------------
// Multi-Mode Cubic-Bezier Tail
// ---------------------------------------------------------------------------

fn draw_tail(
    pixmap: &mut Pixmap,
    palette: &BreedPalette,
    pts: [(f32, f32); 4],
    tail_yowl_u: f32,
    xf: Transform,
) {
    let mut pb = PathBuilder::new();
    pb.move_to(pts[0].0, pts[0].1);
    pb.cubic_to(pts[1].0, pts[1].1, pts[2].0, pts[2].1, pts[3].0, pts[3].1);
    let Some(tail_path) = pb.finish() else {
        return;
    };

    let tail_fur = match palette.pattern {
        BreedPattern::Bicolor | BreedPattern::Siamese => palette.fur_secondary,
        _ => palette.fur_primary,
    };

    let bristle = 1.0 + tail_yowl_u * 0.22;
    stroke_path(
        pixmap,
        &tail_path,
        palette.outline,
        15.6 * bristle,
        LineCap::Round,
        xf,
    );
    stroke_path(
        pixmap,
        &tail_path,
        tail_fur,
        11.4 * bristle,
        LineCap::Round,
        xf,
    );

    match palette.pattern {
        BreedPattern::Tabby => {
            for &t in &[0.40_f32, 0.62, 0.83] {
                let c = eval_cubic(pts, t);
                fill_ellipse(pixmap, c.0, c.1, 5.2, 3.3, palette.fur_secondary, xf);
            }
            fill_circle(pixmap, pts[3].0, pts[3].1, 5.5, palette.fur_secondary, xf);
        }
        BreedPattern::Calico => {
            let mid = eval_cubic(pts, 0.56);
            fill_circle(pixmap, mid.0, mid.1, 5.6, palette.fur_secondary, xf);
            fill_circle(pixmap, pts[3].0, pts[3].1, 5.6, palette.fur_patch_alt, xf);
        }
        BreedPattern::Tuxedo => {
            fill_circle(pixmap, pts[3].0, pts[3].1, 4.6, palette.belly_muzzle, xf);
        }
        _ => {}
    }

    if tail_yowl_u > 0.08 {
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
                2.2,
                xf,
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Continuous Mochi Head+Torso Silhouette (`BODY_SLICES`), Dynamic Ears,
// Parametric 8-Breed Coat Markings & Local `collarColor`
// ---------------------------------------------------------------------------

fn draw_mochi_cat_body(pixmap: &mut Pixmap, layout: &SceneLayout, xf: Transform) {
    let palette = &layout.palette;
    let pose = &layout.pose;

    // 1. Rounded grounded / scruff-dangling hind paws peeking at seated base
    let hind_paw_color = match palette.pattern {
        BreedPattern::Tuxedo => palette.belly_muzzle,
        BreedPattern::Siamese => palette.fur_secondary,
        _ => palette.fur_primary,
    };
    let sc = pose.scruff_amount.clamp(0.0, 1.0);
    let foot_rx = 14.2 * (1.0 - sc * 0.12);
    let foot_ry = 9.6 * (1.0 + sc * 0.22);
    for &(fx, fy) in &layout.hind_paws {
        fill_and_stroke_ellipse(
            pixmap,
            fx,
            fy,
            foot_rx,
            foot_ry,
            hind_paw_color,
            palette.outline,
            2.1,
            xf,
        );
    }

    // 2. Dynamic cat ears (drawn just behind crown so ear bases melt seamlessly into head fur)
    draw_dynamic_ears(pixmap, layout, xf);

    // 3. Continuous seamless mochi head+torso spline (`BODY_SLICES` — zero neck seam!)
    if let Some(mochi_path) = build_continuous_mochi_path(layout) {
        fill_path(pixmap, &mochi_path, palette.fur_primary, xf);
        draw_parametric_coat_markings(pixmap, layout, xf);
        stroke_path(
            pixmap,
            &mochi_path,
            palette.outline,
            2.3,
            LineCap::Round,
            xf,
        );
    }

    // 4. Optional local `collarColor` strap & swinging golden bell
    if let Some((strap_fill, strap_edge)) = layout.collar_color.strap_colors() {
        draw_collar_and_bell(pixmap, layout, strap_fill, strap_edge, xf);
    }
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
        layout.crown_pt.0 + 4.2 * sin_h,
        layout.crown_pt.1 - 4.2 * cos_h,
    );
    let crown_left = (
        l0.0 + 12.0 * cos_h + 6.2 * sin_h,
        l0.1 + 12.0 * sin_h - 6.2 * cos_h,
    );
    let crown_right = (
        r0.0 - 12.0 * cos_h + 6.2 * sin_h,
        r0.1 - 12.0 * sin_h - 6.2 * cos_h,
    );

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
    pb.quad_to(layout.base_pt.0, layout.base_pt.1 + 4.5, last_l.0, last_l.1);

    for i in (1..=9).rev() {
        let p0 = layout.left_pts[i];
        let p1 = layout.left_pts[i - 1];
        pb.quad_to(p0.0, p0.1, (p0.0 + p1.0) * 0.5, (p0.1 + p1.1) * 0.5);
    }
    pb.close();
    pb.finish()
}

fn draw_dynamic_ears(pixmap: &mut Pixmap, layout: &SceneLayout, xf: Transform) {
    let palette = &layout.palette;
    for (idx, ear) in layout.ears.iter().enumerate() {
        let ear_fur = match palette.pattern {
            BreedPattern::Bicolor | BreedPattern::Siamese => palette.fur_secondary,
            BreedPattern::Calico => {
                if idx == 0 {
                    palette.fur_secondary
                } else {
                    palette.fur_patch_alt
                }
            }
            _ => palette.fur_primary,
        };

        let c1 = (
            ear.base_outer.0 + (ear.tip.0 - ear.base_outer.0) * 0.65 + ear.side_sign * 3.5,
            ear.base_outer.1 + (ear.tip.1 - ear.base_outer.1) * 0.65,
        );
        let c2 = (
            ear.base_inner.0 + (ear.tip.0 - ear.base_inner.0) * 0.65 - ear.side_sign * 2.5,
            ear.base_inner.1 + (ear.tip.1 - ear.base_inner.1) * 0.65,
        );

        let mut outer = PathBuilder::new();
        outer.move_to(ear.base_outer.0, ear.base_outer.1);
        outer.quad_to(c1.0, c1.1, ear.tip.0, ear.tip.1);
        outer.quad_to(c2.0, c2.1, ear.base_inner.0, ear.base_inner.1);
        outer.close();

        if let Some(outer_path) = outer.finish() {
            fill_path(pixmap, &outer_path, ear_fur, xf);
            stroke_path(
                pixmap,
                &outer_path,
                palette.outline,
                2.3,
                LineCap::Round,
                xf,
            );
        }

        let mut inner = PathBuilder::new();
        inner.move_to(ear.inner_outer.0, ear.inner_outer.1);
        inner.quad_to(
            (ear.inner_outer.0 + ear.inner_tip.0) * 0.5 + ear.side_sign * 1.6,
            (ear.inner_outer.1 + ear.inner_tip.1) * 0.5,
            ear.inner_tip.0,
            ear.inner_tip.1,
        );
        inner.quad_to(
            (ear.inner_tip.0 + ear.inner_base.0) * 0.5,
            (ear.inner_tip.1 + ear.inner_base.1) * 0.5,
            ear.inner_base.0,
            ear.inner_base.1,
        );
        inner.close();
        if let Some(inner_path) = inner.finish() {
            fill_path(pixmap, &inner_path, palette.inner_ear, xf);
        }
    }
}

fn draw_parametric_coat_markings(pixmap: &mut Pixmap, layout: &SceneLayout, xf: Transform) {
    let palette = &layout.palette;
    let pose = &layout.pose;
    let belly_sp = pose.spine_point_in(
        0.72,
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
    let crown_sheen = layout.head_pt(0.0, -21.0);

    match palette.pattern {
        BreedPattern::Solid => {
            fill_ellipse(
                pixmap,
                crown_sheen.0,
                crown_sheen.1,
                19.0,
                5.4,
                with_alpha(palette.fur_secondary, 175),
                xf,
            );
            fill_ellipse(
                pixmap,
                muzzle_pt.0,
                muzzle_pt.1,
                17.5,
                11.5,
                palette.belly_muzzle,
                xf,
            );
            fill_ellipse(
                pixmap,
                belly_sp.0,
                belly_sp.1 + 2.0,
                22.5 * swell,
                26.5,
                palette.belly_muzzle,
                xf,
            );
        }
        BreedPattern::Bicolor => {
            // Ragdoll inverted-V bicolor mask following deformed temple/cheek slices
            for &(sign, side_pts) in &[(-1.0_f32, &layout.left_pts), (1.0, &layout.right_pts)] {
                let top_anchor = layout.head_pt(sign * 2.5, -25.5);
                let inner_eye = layout.face_pt(sign * 11.5, -3.5);
                let cheek_mid = side_pts[2];
                let mut patch = PathBuilder::new();
                patch.move_to(top_anchor.0, top_anchor.1);
                patch.quad_to(side_pts[0].0, side_pts[0].1, side_pts[1].0, side_pts[1].1);
                patch.quad_to(
                    cheek_mid.0,
                    cheek_mid.1,
                    (cheek_mid.0 + inner_eye.0) * 0.5,
                    cheek_mid.1 + 3.0,
                );
                patch.quad_to(inner_eye.0, inner_eye.1, top_anchor.0, top_anchor.1);
                patch.close();
                if let Some(p) = patch.finish() {
                    fill_path(pixmap, &p, palette.fur_secondary, xf);
                }
            }
            fill_ellipse(
                pixmap,
                muzzle_pt.0,
                muzzle_pt.1,
                20.0,
                13.0,
                palette.belly_muzzle,
                xf,
            );
            fill_ellipse(
                pixmap,
                belly_sp.0,
                belly_sp.1 + 1.0,
                27.5 * swell,
                30.0,
                palette.belly_muzzle,
                xf,
            );
        }
        BreedPattern::Tabby => {
            fill_ellipse(
                pixmap,
                muzzle_pt.0,
                muzzle_pt.1 + 0.5,
                20.5,
                12.5,
                palette.belly_muzzle,
                xf,
            );
            fill_ellipse(
                pixmap,
                belly_sp.0,
                belly_sp.1 + 2.0,
                23.5 * swell,
                27.5,
                palette.belly_muzzle,
                xf,
            );
            // Forehead tabby "M" stripes rotating with head_tilt + parallax
            for &(ox, top_y, bot_y, w) in &[
                (0.0_f32, -25.0_f32, -11.5_f32, 3.1_f32),
                (-9.8, -23.5, -12.5, 2.7),
                (9.8, -23.5, -12.5, 2.7),
            ] {
                draw_line(
                    pixmap,
                    layout.face_pt(ox * 0.85, top_y),
                    layout.face_pt(ox * 0.65, bot_y),
                    palette.fur_secondary,
                    w,
                    xf,
                );
            }
            // Cheek tiger stripes
            for &sign in &[-1.0_f32, 1.0] {
                draw_line(
                    pixmap,
                    layout.face_pt(sign * 34.5, 4.2),
                    layout.face_pt(sign * 44.5, 2.0),
                    palette.fur_secondary,
                    2.3,
                    xf,
                );
                draw_line(
                    pixmap,
                    layout.face_pt(sign * 33.5, 10.0),
                    layout.face_pt(sign * 43.5, 10.8),
                    palette.fur_secondary,
                    2.3,
                    xf,
                );
            }
            // Deformable spine-anchored flank stripes
            for &(t_row, half_off, w) in &[
                (0.60_f32, 34.0_f32, 10.0_f32),
                (0.70, 37.0, 11.5),
                (0.80, 36.5, 10.0),
            ] {
                let sp = pose.spine_point_in(
                    t_row,
                    layout.cat_cx,
                    CANONICAL_CAT_TOP_Y,
                    CANONICAL_CAT_HEIGHT,
                );
                for &sign in &[-1.0_f32, 1.0] {
                    fill_ellipse(
                        pixmap,
                        sp.0 + sign * half_off * swell,
                        sp.1,
                        w,
                        3.1,
                        palette.fur_secondary,
                        xf,
                    );
                }
            }
        }
        BreedPattern::Calico => {
            // Ginger left-temple patch + dark charcoal right-temple patch
            let lp = layout.head_pt(-22.0, -11.5);
            let rp = layout.head_pt(22.5, -11.0);
            fill_ellipse(pixmap, lp.0, lp.1, 16.8, 12.8, palette.fur_secondary, xf);
            fill_ellipse(pixmap, rp.0, rp.1, 16.2, 13.2, palette.fur_patch_alt, xf);

            // Spine-anchored asymmetric flank/hip patches (below shoulder merge root)
            let sh_sp = pose.spine_point_in(
                0.71,
                layout.cat_cx,
                CANONICAL_CAT_TOP_Y,
                CANONICAL_CAT_HEIGHT,
            );
            let hip_sp = pose.spine_point_in(
                0.81,
                layout.cat_cx,
                CANONICAL_CAT_TOP_Y,
                CANONICAL_CAT_HEIGHT,
            );
            fill_ellipse(
                pixmap,
                sh_sp.0 - 33.5 * swell,
                sh_sp.1,
                12.5 * swell,
                15.0,
                palette.fur_patch_alt,
                xf,
            );
            fill_ellipse(
                pixmap,
                hip_sp.0 + 31.0 * swell,
                hip_sp.1,
                15.0 * swell,
                16.5,
                palette.fur_secondary,
                xf,
            );
        }
        BreedPattern::Tuxedo => {
            // Crisp white inverted-V muzzle blaze + tuxedo dress-shirt chest bib
            let top = layout.face_pt(0.0, 1.0);
            let br = layout.face_pt(19.8, 26.0);
            let bot = layout.face_pt(0.0, 30.0);
            let bl = layout.face_pt(-19.8, 26.0);
            let mut blaze = PathBuilder::new();
            blaze.move_to(top.0, top.1);
            blaze.quad_to(br.0 + 3.0, (top.1 + br.1) * 0.5, br.0, br.1);
            blaze.quad_to(bot.0, bot.1, bl.0, bl.1);
            blaze.quad_to(bl.0 - 3.0, (top.1 + bl.1) * 0.5, top.0, top.1);
            blaze.close();
            if let Some(p) = blaze.finish() {
                fill_path(pixmap, &p, palette.belly_muzzle, xf);
            }

            let mut bib = PathBuilder::new();
            let bw = 20.5 * swell;
            bib.move_to(chest_sp.0 - bw, chest_sp.1 - 4.0);
            bib.quad_to(
                chest_sp.0,
                chest_sp.1 + 2.0,
                chest_sp.0 + bw,
                chest_sp.1 - 4.0,
            );
            bib.quad_to(
                belly_sp.0 + bw * 1.22,
                belly_sp.1 + 14.0,
                belly_sp.0,
                belly_sp.1 + 31.0,
            );
            bib.quad_to(
                belly_sp.0 - bw * 1.22,
                belly_sp.1 + 14.0,
                chest_sp.0 - bw,
                chest_sp.1 - 4.0,
            );
            bib.close();
            if let Some(p) = bib.finish() {
                fill_path(pixmap, &p, palette.belly_muzzle, xf);
            }
        }
        BreedPattern::Siamese => {
            // Soft Siamese seal-point facial mask + warm fawn belly highlight
            let mask_c = layout.face_pt(0.0, 5.5);
            fill_ellipse(
                pixmap,
                mask_c.0,
                mask_c.1,
                34.5,
                21.5,
                palette.fur_secondary,
                xf,
            );
            fill_ellipse(
                pixmap,
                belly_sp.0,
                belly_sp.1 + 2.0,
                25.5 * swell,
                26.0,
                palette.belly_muzzle,
                xf,
            );
        }
    }
}

fn draw_collar_and_bell(
    pixmap: &mut Pixmap,
    layout: &SceneLayout,
    strap_fill: Rgba,
    strap_edge: Rgba,
    xf: Transform,
) {
    // Neck slice index 3 corresponds to t = 0.38
    let nl = layout.left_pts[3];
    let nr = layout.right_pts[3];
    let mid_x = (nl.0 + nr.0) * 0.5;
    let mid_y = (nl.1 + nr.1) * 0.5 + 4.5;

    let mut strap = PathBuilder::new();
    strap.move_to(nl.0 + 3.5, nl.1 + 1.0);
    strap.quad_to(mid_x, mid_y + 4.5, nr.0 - 3.5, nr.1 + 1.0);
    if let Some(p) = strap.finish() {
        stroke_path(pixmap, &p, strap_edge, 6.8, LineCap::Round, xf);
        stroke_path(pixmap, &p, strap_fill, 4.4, LineCap::Round, xf);
    }

    let bell_sway =
        (layout.pose.scruff_swing * 2.5 + layout.pose.typing_sway * 1.6).clamp(-4.5, 4.5);
    let bell_x = mid_x + bell_sway;
    let bell_y = mid_y + 4.6;
    fill_and_stroke_circle(
        pixmap,
        bell_x,
        bell_y,
        5.0,
        [0xFF, 0xD8, 0x59, 0xFF],
        strap_edge,
        1.5,
        xf,
    );
    fill_circle(pixmap, bell_x, bell_y + 1.3, 1.3, strap_edge, xf);
}

// ---------------------------------------------------------------------------
// Expressive Goofy-Cute Face (2.5D Parallax, Gaze, Dizzy Spirals, 5-Zone FX)
// ---------------------------------------------------------------------------

fn draw_cat_face(pixmap: &mut Pixmap, layout: &SceneLayout, xf: Transform) {
    let palette = &layout.palette;
    let pose = &layout.pose;

    let happy_blush = matches!(pose.expression, PetExpression::Happy | PetExpression::Love)
        || pose.boop_sneeze_amount > 0.05
        || pose.chin_scratch_amount > 0.10
        || pose.head_pet_amount > 0.10;
    let blush_alpha = if happy_blush { 132_u8 } else { 78_u8 };

    // Rosy mochi blush cheeks
    for &sign in &[-1.0_f32, 1.0] {
        let bp = layout.face_pt(sign * 33.2, 13.5);
        fill_ellipse(
            pixmap,
            bp.0,
            bp.1,
            9.4,
            5.2,
            [0xFF, 0x82, 0xA4, blush_alpha],
            xf,
        );
    }

    // Spring-smoothed gaze (+ cross-eyed convergence during first half of nose-boop!)
    let base_gaze_x = pose.eye_gaze[0] * 3.0;
    let base_gaze_y = pose.eye_gaze[1] * 2.0;

    for (idx, &sign) in [-1.0_f32, 1.0].iter().enumerate() {
        let eye_center = layout.face_pt(sign * 21.6, 0.8);
        let cross_inward = if pose.boop_sneeze_amount > 0.45 {
            -sign * 3.5 * ((pose.boop_sneeze_amount - 0.45) / 0.55)
        } else {
            0.0
        };
        let gaze = (base_gaze_x + cross_inward, base_gaze_y);
        draw_single_eye(pixmap, palette, pose, eye_center, sign, idx == 1, gaze, xf);
    }

    // Nose (+ optional nose-boop ripple / sneeze puff) & expressive mouth
    let nose_pt = layout.nose_center;
    if pose.boop_sneeze_amount > 0.05 {
        let ring_r = 6.8 + (1.0 - pose.boop_sneeze_amount) * 9.0;
        let ring_a = (pose.boop_sneeze_amount * 215.0).round() as u8;
        stroke_circle(
            pixmap,
            nose_pt.0,
            nose_pt.1,
            ring_r,
            with_alpha([0xFF, 0x94, 0xB8, 0xFF], ring_a),
            1.8,
            xf,
        );
    }
    draw_nose_and_mouth(pixmap, layout, xf);

    // Delicate cheek whiskers rotating with head_tilt
    let whisker_col = with_alpha(palette.outline, 195);
    for &sign in &[-1.0_f32, 1.0] {
        for (wa, wb) in whisker_segments(layout, sign) {
            draw_line(pixmap, wa, wb, whisker_col, 1.4, xf);
        }
    }

    // Floating sleepy "zZ"
    if pose.expression == PetExpression::Sleepy || pose.sleep_amount > 0.55 {
        let z_col = with_alpha(palette.collar_accent, 215);
        let z1 = layout.head_pt(40.0, -22.0);
        let z2 = layout.head_pt(48.0, -31.0);
        draw_tiny_z(pixmap, z1.0, z1.1, 5.5, z_col, xf);
        draw_tiny_z(pixmap, z2.0, z2.1, 7.5, z_col, xf);
    }

    // Orbiting dizzy stars above crown when shaken dizzy!
    if pose.dizzy_amount > 0.08 {
        let star_a = (pose.dizzy_amount * 235.0).round() as u8;
        let star_col = [0xFF, 0xD8, 0x4D, star_a];
        let halo_c = layout.head_pt(0.0, -43.0);
        stroke_ellipse(
            pixmap,
            halo_c.0,
            halo_c.1,
            26.0,
            6.5,
            with_alpha(star_col, star_a / 2),
            1.2,
            xf,
        );
        for k in 0..3 {
            let ang = pose.dizzy_phase * 0.65 + (k as f32) * (TAU / 3.0);
            let sx = halo_c.0 + ang.cos() * 26.0;
            let sy = halo_c.1 + ang.sin() * 6.5;
            fill_circle(pixmap, sx, sy, 2.8, star_col, xf);
        }
    }

    // Chin-scratch floating mini hearts & head-pet happy sparkles
    let heart_amt = pose.chin_scratch_amount.max(pose.head_pet_amount * 0.85);
    if heart_amt > 0.10 {
        let ha = (heart_amt * 230.0).round() as u8;
        let rise = (1.0 - heart_amt) * 8.0;
        for &sign in &[-1.0_f32, 1.0] {
            let hp = layout.head_pt(sign * 46.5, -15.0 - rise);
            draw_mini_heart(pixmap, hp.0, hp.1, 4.6, [0xFF, 0x74, 0xA6, ha], xf);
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
    let arc_stroke = if is_dark_coat(palette.fur_primary) {
        palette.eyes
    } else {
        [0x23, 0x22, 0x28, 0xFF]
    };

    let force_open = pose.dizzy_amount > 0.05 || pose.boop_sneeze_amount > 0.48;

    // 1. Nose-boop sneeze phase (< 0.48 of boop timer) or explicit Squint (> < chevrons)
    let is_sneeze_squint = pose.boop_sneeze_amount > 0.05
        && pose.boop_sneeze_amount <= 0.48
        && pose.dizzy_amount <= 0.05;
    if !force_open && (pose.expression == PetExpression::Squint || is_sneeze_squint) {
        let mut pb = PathBuilder::new();
        if side_sign < 0.0 {
            pb.move_to(ex - 9.6, ey - 4.8);
            pb.line_to(ex + 7.8, ey + 0.5);
            pb.line_to(ex - 9.6, ey + 5.6);
        } else {
            pb.move_to(ex + 9.6, ey - 4.8);
            pb.line_to(ex - 7.8, ey + 0.5);
            pb.line_to(ex + 9.6, ey + 5.6);
        }
        if let Some(p) = pb.finish() {
            stroke_path(pixmap, &p, arc_stroke, 2.7, LineCap::Round, xf);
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
        pb.move_to(ex - 11.2, ey + 2.6);
        pb.quad_to(ex, ey - 7.8, ex + 11.2, ey + 2.6);
        if let Some(p) = pb.finish() {
            stroke_path(pixmap, &p, arc_stroke, 2.9, LineCap::Round, xf);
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
        pb.move_to(ex - 11.2, ey - 0.4);
        pb.quad_to(ex, ey + 5.2, ex + 11.2, ey - 0.4);
        if let Some(p) = pb.finish() {
            stroke_path(pixmap, &p, arc_stroke, 2.8, LineCap::Round, xf);
        }
        return;
    }

    let wide_mul = if pose.expression == PetExpression::Surprised
        || pose.tail_yowl_amount > 0.25
        || pose.scruff_amount > 0.35
        || pose.dizzy_amount > 0.1
    {
        1.12
    } else {
        1.0
    };
    let rx = 12.2 * wide_mul;
    let ry = (11.3 * wide_mul * (1.0 - effective_close * 0.82)).max(2.2);

    // Outer dark eye socket rim + luminous breed iris
    fill_ellipse(
        pixmap,
        ex,
        ey,
        rx + 1.4,
        ry + 1.4,
        [0x15, 0x16, 0x1C, 0xFF],
        xf,
    );
    fill_ellipse(pixmap, ex, ey, rx, ry, palette.eyes, xf);

    // Lower iris crescent glow
    fill_ellipse(
        pixmap,
        ex + gaze.0 * 0.35,
        ey + ry * 0.25,
        rx * 0.72,
        ry * 0.50,
        lighten_rgba(palette.eyes, 36),
        xf,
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
        return;
    }

    // 5. Dilated round vs contracted slit pupil
    let dil = pose.pupil_dilation.clamp(0.5, 1.35);
    let pupil_rx = if dil < 0.75 {
        2.8 // sleek vertical slit / startled narrow pupil
    } else {
        5.65 * dil
    };
    let pupil_ry = (ry * (0.68 + 0.10 * dil)).min(ry - 1.0).max(1.8);
    fill_ellipse(
        pixmap,
        ex + gaze.0,
        ey + gaze.1 * 0.7,
        pupil_rx,
        pupil_ry,
        [0x11, 0x12, 0x17, 0xFF],
        xf,
    );

    if pose.expression == PetExpression::Love {
        draw_mini_heart(
            pixmap,
            ex - 2.6 + gaze.0 * 0.4,
            ey - 2.7 + gaze.1 * 0.4,
            4.4,
            [0xFF, 0x7A, 0xAA, 0xFF],
            xf,
        );
    } else {
        fill_circle(
            pixmap,
            ex - 3.8 + gaze.0 * 0.35,
            ey - ry * 0.32 + gaze.1 * 0.35,
            2.85,
            [0xFF, 0xFF, 0xFF, 0xFF],
            xf,
        );
        fill_circle(
            pixmap,
            ex + 3.6 + gaze.0 * 0.35,
            ey + ry * 0.28 + gaze.1 * 0.35,
            1.4,
            [0xFF, 0xFF, 0xFF, 0xE8],
            xf,
        );
    }

    // Grumpy slanted upper eyelid wedge or heavy sleepy upper lid
    if pose.expression == PetExpression::Angry || pose.tail_yowl_amount > 0.35 {
        let mut lid = PathBuilder::new();
        let inner = (ex - side_sign * (rx + 1.2), ey - ry * 0.15);
        let outer = (ex + side_sign * (rx + 1.2), ey - ry * 0.82);
        lid.move_to(inner.0, inner.1);
        lid.line_to(outer.0, outer.1);
        lid.line_to(outer.0, ey - ry - 2.0);
        lid.line_to(inner.0, ey - ry - 2.0);
        lid.close();
        if let Some(p) = lid.finish() {
            fill_path(pixmap, &p, palette.fur_primary, xf);
        }
        draw_line(pixmap, inner, outer, arc_stroke, 2.8, xf);
    } else if pose.expression == PetExpression::Sleepy {
        draw_line(
            pixmap,
            (ex - rx, ey - ry * 0.45),
            (ex + rx, ey - ry * 0.45),
            arc_stroke,
            2.4,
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
            2.1,
            LineCap::Round,
            xf,
        );
    }
    let glint_ang = phase * 0.45 * side_sign;
    fill_circle(
        pixmap,
        cx + glint_ang.cos() * max_rx * 0.36,
        cy + glint_ang.sin() * max_ry * 0.36,
        1.7,
        [0xFF, 0xFF, 0xFF, (alpha / 2).max(90)],
        xf,
    );
}

fn draw_nose_and_mouth(pixmap: &mut Pixmap, layout: &SceneLayout, xf: Transform) {
    let palette = &layout.palette;
    let pose = &layout.pose;
    let (nx, ny) = layout.nose_center;

    // Rounded inverted-triangle cat nose rotated with head
    let nl = layout.face_pt(-4.2, 9.7);
    let nt = layout.face_pt(0.0, 8.6);
    let nr = layout.face_pt(4.2, 9.7);
    let nb = layout.face_pt(0.0, 15.3);
    let mut nose = PathBuilder::new();
    nose.move_to(nl.0, nl.1);
    nose.quad_to(nt.0, nt.1, nr.0, nr.1);
    nose.quad_to((nr.0 + nb.0) * 0.5 + 1.0, (nr.1 + nb.1) * 0.5, nb.0, nb.1);
    nose.quad_to((nl.0 + nb.0) * 0.5 - 1.0, (nl.1 + nb.1) * 0.5, nl.0, nl.1);
    nose.close();
    if let Some(p) = nose.finish() {
        fill_path(pixmap, &p, palette.nose_paw_pads, xf);
    }
    fill_ellipse(
        pixmap,
        nx - 1.0,
        ny - 1.1,
        1.3,
        0.75,
        [0xFF, 0xFF, 0xFF, 0x90],
        xf,
    );

    let mouth_stroke =
        if is_dark_coat(palette.fur_primary) && palette.pattern != BreedPattern::Tuxedo {
            lighten_rgba(palette.outline, 45)
        } else {
            palette.outline
        };

    let open_amt = pose.yawn_amount.max(pose.tail_yowl_amount * 0.85);
    if open_amt > 0.22 || pose.expression == PetExpression::Surprised {
        // Yawn, tail-yowl, or surprised open pink "o"/"O" mouth!
        let m_pt = layout.face_pt(0.0, 19.2);
        let rx = 3.4 + open_amt * 3.0;
        let ry = 3.8 + open_amt * 3.8;
        fill_and_stroke_ellipse(
            pixmap,
            m_pt.0,
            m_pt.1,
            rx,
            ry,
            [0xEC, 0x7A, 0x92, 0xFF],
            mouth_stroke,
            1.6,
            xf,
        );
    } else {
        // Classic goofy-cute "ω" cat mouth
        let ml = layout.face_pt(-7.8, 17.6);
        let mcl = layout.face_pt(-3.8, 21.4);
        let mm = layout.face_pt(0.0, 17.2);
        let mcr = layout.face_pt(3.8, 21.4);
        let mr = layout.face_pt(7.8, 17.6);
        let mut mouth = PathBuilder::new();
        mouth.move_to(ml.0, ml.1);
        mouth.quad_to(mcl.0, mcl.1, mm.0, mm.1);
        mouth.quad_to(mcr.0, mcr.1, mr.0, mr.1);
        if let Some(p) = mouth.finish() {
            stroke_path(pixmap, &p, mouth_stroke, 1.8, LineCap::Round, xf);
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
        fill_path(pixmap, &p, rgba, xf);
    }
}

fn draw_tiny_z(pixmap: &mut Pixmap, x: f32, y: f32, size: f32, rgba: Rgba, xf: Transform) {
    let mut pb = PathBuilder::new();
    pb.move_to(x, y);
    pb.line_to(x + size, y);
    pb.line_to(x, y + size);
    pb.line_to(x + size, y + size);
    if let Some(p) = pb.finish() {
        stroke_path(pixmap, &p, rgba, 1.7, LineCap::Round, xf);
    }
}

// ---------------------------------------------------------------------------
// 65% Compact Desk Keyboard, Mouse / Trackpad & Tapered Plush Forelimbs
// ---------------------------------------------------------------------------

fn draw_compact_65_keyboard(
    pixmap: &mut Pixmap,
    palette: &BreedPalette,
    rect: DesignRect,
    white_keyboard: bool,
    pressed_keys: &BTreeSet<String>,
    guest_ambient_glow: bool,
    xf: Transform,
) {
    let (case_base, case_top, case_border, key_fill, key_border) = if white_keyboard {
        (
            [0xCB, 0xD5, 0xE1, 0xFF],
            [0xF1, 0xF5, 0xF9, 0xFF],
            [0x64, 0x74, 0x8B, 0xFF],
            [0xFF, 0xFF, 0xFF, 0xFF],
            [0x94, 0xA3, 0xB8, 0xFF],
        )
    } else {
        (
            [0x12, 0x15, 0x1C, 0xFF],
            [0x22, 0x27, 0x33, 0xFF],
            [0x47, 0x52, 0x66, 0xFF],
            [0x31, 0x38, 0x47, 0xFF],
            [0x19, 0x1D, 0x26, 0xFF],
        )
    };

    fill_rounded_rect(
        pixmap,
        DesignRect::new(rect.x, rect.y + 2.5, rect.w, rect.h),
        7.5,
        case_base,
        xf,
    );
    fill_and_stroke_rounded_rect(pixmap, rect, 7.5, case_top, case_border, 1.8, xf);

    let mut active_slots = BTreeSet::new();
    for key_id in pressed_keys {
        active_slots.insert(resolve_65_key_slot(key_id));
    }
    if guest_ambient_glow && active_slots.is_empty() {
        active_slots.insert((2, 4));
        active_slots.insert((2, 9));
    }

    let pad_x = 5.5;
    let pad_y = 5.0;
    let inner_w = rect.w - pad_x * 2.0;
    let inner_h = rect.h - pad_y * 2.0;
    let rows = 5_usize;
    let cols = 15_usize;
    let gap = 1.6_f32;
    let row_h = (inner_h - gap * ((rows - 1) as f32)) / (rows as f32);
    let unit_w = (inner_w - gap * ((cols - 1) as f32)) / (cols as f32);

    for r in 0..rows {
        let ky0 = rect.y + pad_y + (r as f32) * (row_h + gap);
        if r < 4 {
            for c in 0..cols {
                let kx0 = rect.x + pad_x + (c as f32) * (unit_w + gap);
                let is_pressed = active_slots.contains(&(r, c));
                let y_shift = if is_pressed { 1.0 } else { 0.0 };
                let fill = if is_pressed {
                    palette.collar_accent
                } else {
                    key_fill
                };
                let kr = DesignRect::new(kx0, ky0 + y_shift, unit_w, row_h);
                fill_and_stroke_rounded_rect(pixmap, kr, 1.8, fill, key_border, 0.8, xf);
            }
        } else {
            let spans: &[(usize, usize)] = &[
                (0, 1),
                (1, 1),
                (2, 1),
                (3, 6),
                (9, 1),
                (10, 1),
                (11, 1),
                (12, 1),
                (13, 1),
                (14, 1),
            ];
            for &(start_c, span_cols) in spans {
                let kx0 = rect.x + pad_x + (start_c as f32) * (unit_w + gap);
                let kw = (span_cols as f32) * unit_w + ((span_cols - 1) as f32) * gap;
                let is_pressed =
                    (start_c..start_c + span_cols).any(|c| active_slots.contains(&(4, c)));
                let y_shift = if is_pressed { 1.0 } else { 0.0 };
                let fill = if is_pressed {
                    palette.collar_accent
                } else {
                    key_fill
                };
                let kr = DesignRect::new(kx0, ky0 + y_shift, kw, row_h);
                fill_and_stroke_rounded_rect(pixmap, kr, 1.8, fill, key_border, 0.8, xf);
            }
        }
    }
}

/// Deterministic key-name mapper onto the 5×15 65% compact keyboard matrix.
fn resolve_65_key_slot(raw: &str) -> (usize, usize) {
    let lower = raw.trim().to_ascii_lowercase();
    let key = lower
        .strip_prefix("key")
        .or_else(|| lower.strip_prefix("digit"))
        .unwrap_or(&lower);

    match key {
        "escape" | "esc" => (0, 0),
        "1" => (0, 1),
        "2" => (0, 2),
        "3" => (0, 3),
        "4" => (0, 4),
        "5" => (0, 5),
        "6" => (0, 6),
        "7" => (0, 7),
        "8" => (0, 8),
        "9" => (0, 9),
        "0" => (0, 10),
        "minus" | "-" => (0, 11),
        "equal" | "=" => (0, 12),
        "backspace" => (0, 13),
        "home" | "grave" | "`" => (0, 14),

        "tab" => (1, 0),
        "q" => (1, 1),
        "w" => (1, 2),
        "e" => (1, 3),
        "r" => (1, 4),
        "t" => (1, 5),
        "y" => (1, 6),
        "u" => (1, 7),
        "i" => (1, 8),
        "o" => (1, 9),
        "p" => (1, 10),
        "bracketleft" | "[" => (1, 11),
        "bracketright" | "]" => (1, 12),
        "backslash" | "\\" => (1, 13),
        "pageup" => (1, 14),

        "caps" | "capslock" | "caps_lock" => (2, 0),
        "a" => (2, 1),
        "s" => (2, 2),
        "d" => (2, 3),
        "f" => (2, 4),
        "g" => (2, 5),
        "h" => (2, 6),
        "j" => (2, 7),
        "k" => (2, 8),
        "l" => (2, 9),
        "semicolon" | ";" => (2, 10),
        "quote" | "'" => (2, 11),
        "enter" | "return" => (2, 13),
        "pagedown" => (2, 14),

        "shiftleft" | "lshift" | "shift" => (3, 0),
        "z" => (3, 2),
        "x" => (3, 3),
        "c" => (3, 4),
        "v" => (3, 5),
        "b" => (3, 6),
        "n" => (3, 7),
        "m" => (3, 8),
        "comma" | "," => (3, 9),
        "period" | "." => (3, 10),
        "slash" | "/" => (3, 11),
        "shiftright" | "rshift" => (3, 12),
        "arrowup" | "up" => (3, 13),
        "delete" | "del" => (3, 14),

        "controlleft" | "lctrl" | "ctrl" => (4, 0),
        "superleft" | "meta" | "win" | "super" => (4, 1),
        "altleft" | "lalt" | "alt" => (4, 2),
        "space" | " " => (4, 5),
        "altright" | "ralt" => (4, 9),
        "controlright" | "rctrl" | "fn" => (4, 10),
        "arrowleft" | "left" => (4, 12),
        "arrowdown" | "down" => (4, 13),
        "arrowright" | "right" => (4, 14),

        other => {
            let hash = other.bytes().fold(2166136261_u32, |acc, b| {
                (acc ^ u32::from(b)).wrapping_mul(16777619)
            });
            let row = ((hash as usize) % 3) + 1;
            let col = (((hash >> 8) as usize) % 12) + 1;
            (row, col)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_mouse_or_trackpad(
    pixmap: &mut Pixmap,
    palette: &BreedPalette,
    pad_rect: DesignRect,
    white_theme: bool,
    trackpad_enabled: bool,
    cursor_pos: [f32; 2],
    click_impulse: f32,
    xf: Transform,
) -> (f32, f32) {
    let ux = cursor_pos[0].clamp(0.0, 1.0);
    let uy = cursor_pos[1].clamp(0.0, 1.0);
    let pad_cx = pad_rect.x + pad_rect.w * 0.5;
    let pad_cy = pad_rect.y + pad_rect.h * 0.5;

    if trackpad_enabled {
        let (tp_fill, tp_border) = if white_theme {
            ([0xEC, 0xF0, 0xF6, 0xFF], [0x64, 0x74, 0x8B, 0xFF])
        } else {
            ([0x21, 0x26, 0x32, 0xFF], [0x47, 0x52, 0x66, 0xFF])
        };
        fill_and_stroke_rounded_rect(pixmap, pad_rect, 6.5, tp_fill, tp_border, 1.7, xf);

        let tx = pad_cx + (ux - 0.5) * 28.0;
        let ty = pad_cy + (uy - 0.5) * 24.0;
        fill_circle(
            pixmap,
            tx,
            ty,
            6.2 + click_impulse * 3.0,
            with_alpha(palette.collar_accent, 115),
            xf,
        );
        fill_circle(pixmap, tx, ty, 3.0, palette.collar_accent, xf);
        (tx, ty)
    } else {
        fill_and_stroke_rounded_rect(
            pixmap,
            pad_rect,
            8.0,
            [0x19, 0x1E, 0x29, 0xEC],
            [0x3B, 0x44, 0x57, 0xFF],
            1.4,
            xf,
        );

        let mx = pad_cx + (ux - 0.5) * 20.0;
        let my = pad_cy + (uy - 0.5) * 16.0;
        let (mouse_body, mouse_border) = if white_theme {
            ([0xF8, 0xFA, 0xFC, 0xFF], [0x47, 0x55, 0x69, 0xFF])
        } else {
            ([0x33, 0x3B, 0x4B, 0xFF], [0x11, 0x14, 0x1B, 0xFF])
        };
        fill_and_stroke_ellipse(
            pixmap,
            mx,
            my,
            11.0,
            14.5,
            mouse_body,
            mouse_border,
            1.6,
            xf,
        );
        if click_impulse > 0.1 {
            fill_ellipse(
                pixmap,
                mx,
                my - 6.0,
                8.5,
                5.5,
                with_alpha(palette.collar_accent, (click_impulse * 170.0) as u8),
                xf,
            );
        }
        fill_rounded_rect(
            pixmap,
            DesignRect::new(mx - 1.4, my - 9.0, 2.8, 5.6),
            1.2,
            palette.collar_accent,
            xf,
        );
        (mx, my - 2.0)
    }
}

fn draw_main_forepaws(
    pixmap: &mut Pixmap,
    layout: &SceneLayout,
    kb_rect: DesignRect,
    pointer_anchor: (f32, f32),
    pet: &PetState,
    xf: Transform,
) {
    let (left_target, left_impulse, right_target, right_impulse) =
        compute_main_forepaw_targets(layout, kb_rect, pointer_anchor, pet);

    draw_tapered_plush_arm(
        pixmap,
        &layout.palette,
        layout.left_shoulder,
        left_target,
        left_impulse,
        -1.0,
        xf,
    );
    draw_tapered_plush_arm(
        pixmap,
        &layout.palette,
        layout.right_shoulder,
        right_target,
        right_impulse,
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
/// feathering both alpha and stroke width from `0` into full lineart so the shoulder root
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

/// Draw a tapered plush forelimb with a fur-colored shoulder merge cap, graduated outline fade
/// starting past ~36% down the sleeve, and an open-wrist rounded mitten paw.
fn draw_tapered_plush_arm(
    pixmap: &mut Pixmap,
    palette: &BreedPalette,
    shoulder: (f32, f32),
    paw_pos: (f32, f32),
    strike_impulse: f32,
    side_sign: f32,
    xf: Transform,
) {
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

    let r_shoulder = 11.4_f32;
    let r_wrist = 7.9 + tuck_u * 0.9;
    let bow = (len * 0.065 + tuck_u * 2.2).min(6.0);
    let mid_x = (shoulder.0 + wx) * 0.5 + side_sign * bow;
    let mid_y = (shoulder.1 + wy) * 0.5 - (1.8 - tuck_u * 0.8);

    let r_mid = r_shoulder * (0.90 + tuck_u * 0.04);
    let s_pos = (shoulder.0 + nx * r_shoulder, shoulder.1 + ny * r_shoulder);
    let s_neg = (shoulder.0 - nx * r_shoulder, shoulder.1 - ny * r_shoulder);
    let m_pos = (mid_x + nx * r_mid, mid_y + ny * r_mid);
    let m_neg = (mid_x - nx * r_mid, mid_y - ny * r_mid);
    let w_pos = (wx + nx * r_wrist, wy + ny * r_wrist);
    let w_neg = (wx - nx * r_wrist, wy - ny * r_wrist);

    // 1. Fur-colored shoulder merge cap + plush tapered sleeve fill (erases any body-outline seam)
    fill_circle(
        pixmap,
        shoulder.0,
        shoulder.1,
        r_shoulder * 1.06,
        palette.fur_primary,
        xf,
    );

    let mut sleeve = PathBuilder::new();
    sleeve.move_to(s_pos.0, s_pos.1);
    sleeve.quad_to(m_pos.0, m_pos.1, w_pos.0, w_pos.1);
    sleeve.line_to(w_neg.0, w_neg.1);
    sleeve.quad_to(m_neg.0, m_neg.1, s_neg.0, s_neg.1);
    sleeve.close();
    if let Some(p) = sleeve.finish() {
        fill_path(pixmap, &p, palette.fur_primary, xf);
    }

    let paw_color = match palette.pattern {
        BreedPattern::Tuxedo => palette.belly_muzzle,
        BreedPattern::Siamese => palette.fur_secondary,
        _ => palette.fur_primary,
    };

    if strike_impulse > 0.12 {
        let ring_r = 12.0 + (1.0 - strike_impulse) * 7.5;
        let ring_a = (strike_impulse * 185.0).round() as u8;
        stroke_circle(
            pixmap,
            paw_pos.0,
            paw_pos.1,
            ring_r,
            with_alpha(palette.collar_accent, ring_a),
            1.7,
            xf,
        );
    }

    // 2. Rounded plush mitten paw oriented along the limb direction
    let squash = 1.0 + strike_impulse * 0.14;
    let paw_along = (8.7 + tuck_u * 0.7) / squash.sqrt();
    let paw_across = (10.4 + tuck_u * 0.5) * squash;
    fill_circle(pixmap, wx, wy, r_wrist * 0.96, paw_color, xf);
    if let Some(paw_fill) =
        build_oriented_ellipse_path(paw_pos, (ux, uy), (nx, ny), paw_along, paw_across)
    {
        fill_path(pixmap, &paw_fill, paw_color, xf);
    }

    // 3. Graduated faded sleeve outlines (0% over upper 36% shoulder root -> 100% toward wrist)
    stroke_faded_quad_edge(pixmap, s_pos, m_pos, w_pos, palette.outline, 2.05, xf);
    stroke_faded_quad_edge(pixmap, s_neg, m_neg, w_neg, palette.outline, 2.05, xf);

    // 4. Open-wrist rounded mitten outline + oriented toe-bean creases
    if let Some(paw_arc) =
        build_open_paw_contour_path(paw_pos, (ux, uy), (nx, ny), paw_along, paw_across)
    {
        stroke_path(pixmap, &paw_arc, palette.outline, 2.0, LineCap::Round, xf);
    }

    let crease_col = with_alpha(palette.outline, 170);
    for &bean_sign in &[-1.0_f32, 1.0] {
        let u0 = paw_along * 0.24;
        let u1 = paw_along * 0.78;
        let n0 = bean_sign * paw_across * 0.30;
        let n1 = bean_sign * paw_across * 0.33;
        draw_line(
            pixmap,
            (paw_pos.0 + ux * u0 + nx * n0, paw_pos.1 + uy * u0 + ny * n0),
            (paw_pos.0 + ux * u1 + nx * n1, paw_pos.1 + uy * u1 + ny * n1),
            crease_col,
            1.3,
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
    match prop {
        CompanionProp::Cushion => {
            fill_and_stroke_ellipse(
                pixmap,
                cx,
                223.0,
                63.0,
                18.5,
                with_alpha(palette.collar_accent, 225),
                palette.outline,
                2.0,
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
                [0x6B, 0x48, 0x28, 0xFF],
                2.0,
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
    white_keyboard: bool,
    xf: Transform,
) {
    let cx = layout.cat_cx;
    let palette = &layout.palette;
    let (l_pt, l_pulse, r_pt, r_pulse) = compute_guest_forepaws(layout, guest);

    match guest.prop {
        CompanionProp::Keyboard => {
            let kb_rect = layout
                .keyboard_rect
                .unwrap_or(DesignRect::new(75.5, 222.0, 164.0, 54.0));
            let empty = BTreeSet::new();
            let typing_active = guest.is_typing_badge_visible();
            draw_compact_65_keyboard(
                pixmap,
                palette,
                kb_rect,
                white_keyboard,
                &empty,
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
        l_pt,
        l_pulse,
        -1.0,
        xf,
    );
    draw_tapered_plush_arm(
        pixmap,
        palette,
        layout.right_shoulder,
        r_pt,
        r_pulse,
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
        fill_path(pixmap, &tp, [252, 253, 255, card_a], xf);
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
// Low-level `tiny-skia` Vector Helpers
// ---------------------------------------------------------------------------

#[inline]
fn paint_from_rgba(rgba: Rgba) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]));
    paint.anti_alias = true;
    paint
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
fn is_dark_coat(c: Rgba) -> bool {
    (u32::from(c[0]) * 299 + u32::from(c[1]) * 587 + u32::from(c[2]) * 114) / 1000 < 80
}

fn fill_path(pixmap: &mut Pixmap, path: &Path, rgba: Rgba, xf: Transform) {
    if rgba[3] == 0 {
        return;
    }
    let paint = paint_from_rgba(rgba);
    pixmap.fill_path(path, &paint, FillRule::Winding, xf, None);
}

fn stroke_path(
    pixmap: &mut Pixmap,
    path: &Path,
    rgba: Rgba,
    width: f32,
    cap: LineCap,
    xf: Transform,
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
    pixmap.stroke_path(path, &paint, &stroke, xf, None);
}

fn draw_line(
    pixmap: &mut Pixmap,
    p0: (f32, f32),
    p1: (f32, f32),
    rgba: Rgba,
    width: f32,
    xf: Transform,
) {
    let mut pb = PathBuilder::new();
    pb.move_to(p0.0, p0.1);
    pb.line_to(p1.0, p1.1);
    if let Some(p) = pb.finish() {
        stroke_path(pixmap, &p, rgba, width, LineCap::Round, xf);
    }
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

fn fill_ellipse(
    pixmap: &mut Pixmap,
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    rgba: Rgba,
    xf: Transform,
) {
    if let Some(p) = build_ellipse_path(cx, cy, rx, ry) {
        fill_path(pixmap, &p, rgba, xf);
    }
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
        stroke_path(pixmap, &p, stroke_rgba, stroke_w, LineCap::Round, xf);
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
        fill_path(pixmap, &p, fill_rgba, xf);
        stroke_path(pixmap, &p, stroke_rgba, stroke_w, LineCap::Round, xf);
    }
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
        fill_path(pixmap, &p, fill_rgba, xf);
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
        stroke_path(pixmap, &p, stroke_rgba, stroke_w, LineCap::Round, xf);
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
        fill_path(pixmap, &p, fill_rgba, xf);
        stroke_path(pixmap, &p, stroke_rgba, stroke_w, LineCap::Round, xf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_65_key_slot_maps_caps_and_capslock_to_row_2_col_0() {
        assert_eq!(resolve_65_key_slot("caps"), (2, 0));
        assert_eq!(resolve_65_key_slot("capslock"), (2, 0));
        assert_eq!(resolve_65_key_slot("Caps_Lock"), (2, 0));
    }
}
