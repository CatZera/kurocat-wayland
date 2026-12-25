//! Procedural 2D KuroCat, desk peripherals, companion props, bubbles, and `Guest Typing Feedback`
//! rendered cleanly at arbitrary fractional scales with `tiny-skia`.

use std::collections::BTreeSet;
use std::f32::consts::{PI, TAU};

use kurocat_core::animation::{
    blink_closure_from_phase, tail_sway_from_phase, CLICK_REACTION_DURATION_SECS,
    GUEST_TYPING_BADGE_DURATION_SECS, PAW_STRIKE_DURATION_SECS,
};
use kurocat_core::{
    BreedPalette, BreedPattern, CompanionProp, GuestPetState, PawSide, PetExpression, PetState,
    Rgba, SpeechBubble,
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

/// Shared geometric layout used identically by both `draw_scene` and `hit_test_scene`.
#[derive(Debug, Clone)]
struct SceneLayout {
    cat_cx: f32,
    head_cy: f32,
    nose_center: (f32, f32),
    nose_hit_radius: f32,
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
        let cat_cx = 164.0;
        let boop_u = (pet.nose_click_timer_secs / CLICK_REACTION_DURATION_SECS).clamp(0.0, 1.0);
        let boop_bounce = -2.8 * (boop_u * PI).sin();
        let head_cy = 113.0 + boop_bounce;
        let nose_center = (cat_cx, head_cy + 12.0);

        let sway = pet.tail_sway_offset();
        let wag_u = (pet.tail_click_timer_secs / CLICK_REACTION_DURATION_SECS).clamp(0.0, 1.0);
        let wag = (pet.tail_click_timer_secs * 26.0).sin() * wag_u;
        let tail_bezier = compute_tail_bezier(cat_cx, sway, wag);

        let keyboard_rect = Some(DesignRect::new(84.0, 222.0, 164.0, 54.0));
        let mouse_pad_rect = Some(DesignRect::new(22.0, 226.0, 56.0, 50.0));

        let name_tag_rect = if main.inline_chat.is_none() {
            main.name_tag
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|label| default_name_tag_rect(cat_cx, label))
        } else {
            None
        };

        Self {
            cat_cx,
            head_cy,
            nose_center,
            nose_hit_radius: 12.5,
            tail_bezier,
            keyboard_rect,
            mouse_pad_rect,
            name_tag_rect,
        }
    }

    fn from_guest(guest_scene: &GuestPetScene) -> Self {
        let guest = &guest_scene.guest;
        let cat_cx = 157.5;
        let head_cy = 113.0;
        let nose_center = (cat_cx, head_cy + 12.0);

        let sway = tail_sway_from_phase(guest.tail_sway_phase);
        let tail_bezier = compute_tail_bezier(cat_cx, sway, 0.0);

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

        Self {
            cat_cx,
            head_cy,
            nose_center,
            nose_hit_radius: 12.5,
            tail_bezier,
            keyboard_rect,
            mouse_pad_rect: None,
            name_tag_rect,
        }
    }
}

fn compute_tail_bezier(cat_cx: f32, sway: f32, wag: f32) -> [(f32, f32); 4] {
    let p0 = (cat_cx + 41.0, 204.0);
    let p1 = (cat_cx + 76.0, 206.0 - 7.0 * sway);
    let p2 = (
        cat_cx + 102.0 + 7.0 * sway + 8.0 * wag,
        171.0 + 13.0 * sway + 10.0 * wag,
    );
    let p3 = (
        cat_cx + 90.0 + 13.0 * sway + 11.0 * wag,
        142.0 + 15.0 * sway - 7.0 * wag.abs(),
    );
    [p0, p1, p2, p3]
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
/// using the exact canonical `SceneLayout` of `scene`.
pub(crate) fn hit_test_scene(
    scene: &RenderScene,
    logical_x: f32,
    logical_y: f32,
    logical_w: f32,
    logical_h: f32,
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
    let layout = SceneLayout::from_scene(scene);

    if let Some(tag_rect) = layout.name_tag_rect {
        if tag_rect.contains(dx, dy) {
            return HitZone::NameTag;
        }
    }

    // Nose boop zone takes priority over head/body silhouette so nose clicks always trigger reactions.
    let ndx = dx - layout.nose_center.0;
    let ndy = dy - layout.nose_center.1;
    if ndx * ndx + ndy * ndy <= layout.nose_hit_radius * layout.nose_hit_radius {
        return HitZone::Nose;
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

    // Visible outer tail shaft & tip (outside main torso half-width) triggers tail reaction.
    if dx > layout.cat_cx + 40.0 && distance_to_cubic_bezier(dx, dy, layout.tail_bezier) <= 13.0 {
        return HitZone::Tail;
    }

    if point_in_cat_body(dx, dy, layout.cat_cx, layout.head_cy) {
        return HitZone::Body;
    }

    if distance_to_cubic_bezier(dx, dy, layout.tail_bezier) <= 13.0 {
        return HitZone::Tail;
    }

    HitZone::None
}

fn point_in_cat_body(dx: f32, dy: f32, cx: f32, head_cy: f32) -> bool {
    // Head ellipse
    let hx = (dx - cx) / 48.0;
    let hy = (dy - head_cy) / 38.0;
    if hx * hx + hy * hy <= 1.0 {
        return true;
    }

    // Left and right ear triangles
    let left_ear = [
        (cx - 44.0, head_cy - 14.0),
        (cx - 35.0, head_cy - 51.0),
        (cx - 10.0, head_cy - 31.0),
    ];
    let right_ear = [
        (cx + 10.0, head_cy - 31.0),
        (cx + 35.0, head_cy - 51.0),
        (cx + 44.0, head_cy - 14.0),
    ];
    if point_in_triangle((dx, dy), left_ear) || point_in_triangle((dx, dy), right_ear) {
        return true;
    }

    // Plump seated torso
    let tx = (dx - cx) / 55.0;
    let ty = (dy - 183.0) / 45.0;
    if tx * tx + ty * ty <= 1.0 {
        return true;
    }

    false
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

/// Stream every active canonical-design (`315 x 330`) analytic geometry primitive for `scene`
/// into `emit` with zero heap allocations.
pub(crate) fn for_each_scene_analytic_primitive(
    scene: &RenderScene,
    mut emit: impl FnMut(AnalyticPrimitive),
) {
    let layout = SceneLayout::from_scene(scene);
    let cx = layout.cat_cx;
    let head_cy = layout.head_cy;

    // 1. Common seated cat silhouette: head, whiskers, ears, neck/collar, torso, hind paws, tail
    emit(AnalyticPrimitive::Ellipse {
        cx,
        cy: head_cy + 0.5,
        rx: 49.0,
        ry: 37.0,
    });
    for sign in [-1.0_f32, 1.0] {
        emit(AnalyticPrimitive::Capsule {
            a: (cx + sign * 35.0, head_cy + 11.0),
            b: (cx + sign * 50.0, head_cy + 8.5),
            radius: 1.5,
        });
        emit(AnalyticPrimitive::Capsule {
            a: (cx + sign * 35.0, head_cy + 15.5),
            b: (cx + sign * 49.5, head_cy + 17.5),
            radius: 1.5,
        });
        emit(AnalyticPrimitive::Triangle {
            pts: [
                (cx + sign * 43.2, head_cy - 11.0),
                (cx + sign * 34.5, head_cy - 51.2),
                (cx + sign * 10.0, head_cy - 28.0),
            ],
        });
        emit(AnalyticPrimitive::Capsule {
            a: (cx + sign * 40.5, head_cy - 15.0),
            b: (cx + sign * 35.0, head_cy - 45.5),
            radius: 6.0,
        });
        emit(AnalyticPrimitive::Ellipse {
            cx: cx + sign * 36.0,
            cy: 219.0,
            rx: 15.6,
            ry: 10.9,
        });
    }
    emit(AnalyticPrimitive::Ellipse {
        cx,
        cy: head_cy + 35.0,
        rx: 32.5,
        ry: 8.5,
    });
    emit(AnalyticPrimitive::Ellipse {
        cx,
        cy: 184.0,
        rx: 51.0,
        ry: 41.5,
    });

    const TAIL_CAPSULES: usize = 6;
    let mut prev_tail = layout.tail_bezier[0];
    for i in 1..=TAIL_CAPSULES {
        let cur_tail = eval_cubic(layout.tail_bezier, (i as f32) / (TAIL_CAPSULES as f32));
        emit(AnalyticPrimitive::Capsule {
            a: prev_tail,
            b: cur_tail,
            radius: 8.1,
        });
        prev_tail = cur_tail;
    }

    match scene {
        RenderScene::Main(main) => {
            let pet = &main.pet;
            let tail_wag_u =
                (pet.tail_click_timer_secs / CLICK_REACTION_DURATION_SECS).clamp(0.0, 1.0);
            if tail_wag_u > 0.08 {
                let tip = layout.tail_bezier[3];
                emit(AnalyticPrimitive::Ellipse {
                    cx: tip.0 + 9.0,
                    cy: tip.1 - 8.0,
                    rx: 10.5,
                    ry: 12.0,
                });
            }

            let nose_boop_u =
                (pet.nose_click_timer_secs / CLICK_REACTION_DURATION_SECS).clamp(0.0, 1.0);
            let effective_expr = if nose_boop_u > 0.15 {
                PetExpression::Happy
            } else if tail_wag_u > 0.2 && pet.expression == PetExpression::Neutral {
                PetExpression::Surprised
            } else {
                pet.expression
            };
            if effective_expr == PetExpression::Sleepy {
                emit(AnalyticPrimitive::RoundedRect {
                    rect: DesignRect::new(cx + 37.0, head_cy - 32.0, 18.0, 17.0),
                    radius: 3.0,
                });
            }

            let kb_rect = layout
                .keyboard_rect
                .unwrap_or(DesignRect::new(84.0, 222.0, 164.0, 54.0));
            emit(AnalyticPrimitive::RoundedRect {
                rect: DesignRect::new(
                    kb_rect.x - 0.9,
                    kb_rect.y - 0.9,
                    kb_rect.w + 1.8,
                    kb_rect.h + 3.4,
                ),
                radius: 7.5,
            });

            let mp_rect = layout
                .mouse_pad_rect
                .unwrap_or(DesignRect::new(22.0, 226.0, 56.0, 50.0));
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
            let (left_target, left_strike_u, right_target, right_strike_u) =
                compute_main_forepaw_targets(kb_rect, pointer_anchor, pet);
            emit_arm_and_paw_analytic(&mut emit, (cx - 34.0, 170.0), left_target, left_strike_u);
            emit_arm_and_paw_analytic(&mut emit, (cx + 34.0, 170.0), right_target, right_strike_u);

            if let Some(bubble) = &pet.active_bubble {
                emit_speech_bubble_analytic(&mut emit, bubble, cx, (head_cy - 44.0).max(56.0));
            }

            if main.inline_chat.is_some() {
                emit_inline_chat_analytic(&mut emit);
            } else if let Some(tag_rect) = layout.name_tag_rect {
                emit_inflated_pill(&mut emit, tag_rect, 0.8, 10.0);
            }
        }
        RenderScene::Guest(guest_scene) => {
            let guest = &guest_scene.guest;
            let left_shoulder = (cx - 33.0, 170.0);
            let right_shoulder = (cx + 33.0, 170.0);

            match guest.prop {
                CompanionProp::Pure => {
                    let pure_alpha = guest.pure_tap_alpha();
                    let (left_dy, left_pulse, right_dy, right_pulse) = if pure_alpha > 0.0 {
                        let lift = (pure_alpha * PI).sin() * 6.5;
                        match guest.pure_paw_side {
                            PawSide::Left => (lift, pure_alpha, 0.0, 0.0),
                            PawSide::Right => (0.0, 0.0, lift, pure_alpha),
                        }
                    } else {
                        (0.0, 0.0, 0.0, 0.0)
                    };
                    emit_arm_and_paw_analytic(
                        &mut emit,
                        left_shoulder,
                        (cx - 19.0, 219.0 + left_dy),
                        left_pulse,
                    );
                    emit_arm_and_paw_analytic(
                        &mut emit,
                        right_shoulder,
                        (cx + 19.0, 219.0 + right_dy),
                        right_pulse,
                    );
                }
                CompanionProp::Cushion => {
                    emit(AnalyticPrimitive::Ellipse {
                        cx,
                        cy: 223.0,
                        rx: 64.0,
                        ry: 19.5,
                    });
                    emit_arm_and_paw_analytic(&mut emit, left_shoulder, (cx - 19.0, 219.0), 0.0);
                    emit_arm_and_paw_analytic(&mut emit, right_shoulder, (cx + 19.0, 219.0), 0.0);
                }
                CompanionProp::Scratcher => {
                    emit(AnalyticPrimitive::RoundedRect {
                        rect: DesignRect::new(cx - 65.0, 213.0, 130.0, 28.0),
                        radius: 7.5,
                    });
                    emit_arm_and_paw_analytic(&mut emit, left_shoulder, (cx - 19.0, 219.0), 0.0);
                    emit_arm_and_paw_analytic(&mut emit, right_shoulder, (cx + 19.0, 219.0), 0.0);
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
                    let bob = if guest.is_typing_badge_visible() {
                        (guest.typing_badge_timer_secs * 18.0).sin() * 3.0
                    } else {
                        0.0
                    };
                    emit_arm_and_paw_analytic(
                        &mut emit,
                        left_shoulder,
                        (cx - 24.0, kb_rect.y + 16.0 + bob.max(0.0)),
                        0.0,
                    );
                    emit_arm_and_paw_analytic(
                        &mut emit,
                        right_shoulder,
                        (cx + 24.0, kb_rect.y + 16.0 + (-bob).max(0.0)),
                        0.0,
                    );
                }
                CompanionProp::Book => {
                    emit(AnalyticPrimitive::RoundedRect {
                        rect: DesignRect::new(cx - 49.0, 221.0, 98.0, 38.0),
                        radius: 5.5,
                    });
                    emit_arm_and_paw_analytic(&mut emit, left_shoulder, (cx - 24.0, 224.0), 0.0);
                    emit_arm_and_paw_analytic(&mut emit, right_shoulder, (cx + 24.0, 224.0), 0.0);
                }
                CompanionProp::Cafe => {
                    emit_arm_and_paw_analytic(&mut emit, left_shoulder, (cx - 22.0, 220.0), 0.0);
                    emit_arm_and_paw_analytic(&mut emit, right_shoulder, (cx + 12.0, 220.0), 0.0);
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

            if guest.show_guest_typing && guest.typing_badge_alpha() > 0.004 {
                emit_inflated_pill(&mut emit, TYPING_BADGE_DESIGN_RECT, 0.8, 12.7);
            }

            if let Some(bubble) = &guest.chat_bubble {
                emit_speech_bubble_analytic(&mut emit, bubble, cx, (head_cy - 44.0).max(56.0));
            }

            if guest_scene.inline_chat.is_some() {
                emit_inline_chat_analytic(&mut emit);
            } else if let Some(tag_rect) = layout.name_tag_rect {
                emit_inflated_pill(&mut emit, tag_rect, 0.8, 10.0);
            }
        }
    }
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

fn compute_main_forepaw_targets(
    kb_rect: DesignRect,
    pointer_anchor: (f32, f32),
    pet: &PetState,
) -> ((f32, f32), f32, (f32, f32), f32) {
    let left_strike_u = (pet.left_paw_timer_secs / PAW_STRIKE_DURATION_SECS).clamp(0.0, 1.0);
    let right_strike_u = (pet.right_paw_timer_secs / PAW_STRIKE_DURATION_SECS).clamp(0.0, 1.0);

    let (first_left, first_any, last_right, last_any) =
        analytic_pressed_key_anchors(kb_rect, &pet.pressed_keys);

    let left_target = if left_strike_u > 0.02 {
        let key_pt = first_left
            .or(first_any)
            .unwrap_or((kb_rect.x + kb_rect.w * 0.30, kb_rect.y + kb_rect.h * 0.52));
        let blend = (left_strike_u * PI).sin().max(0.45);
        (
            pointer_anchor.0 + (key_pt.0 - pointer_anchor.0) * blend,
            pointer_anchor.1 + (key_pt.1 - pointer_anchor.1) * blend,
        )
    } else {
        pointer_anchor
    };

    let right_idle = (kb_rect.x + kb_rect.w * 0.77, kb_rect.y + 4.0);
    let right_target = if right_strike_u > 0.02 {
        let key_pt = last_right
            .or(last_any)
            .unwrap_or((kb_rect.x + kb_rect.w * 0.68, kb_rect.y + kb_rect.h * 0.52));
        let blend = (right_strike_u * PI).sin().max(0.5);
        (
            right_idle.0 + (key_pt.0 - right_idle.0) * blend,
            right_idle.1 + (key_pt.1 - right_idle.1) * blend,
        )
    } else {
        right_idle
    };

    (left_target, left_strike_u, right_target, right_strike_u)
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
) {
    let ctrl_x = (shoulder.0 + paw_pos.0) * 0.5 + (paw_pos.0 - shoulder.0) * 0.16;
    let ctrl_y = (shoulder.1 + paw_pos.1) * 0.5 - 6.0;
    // Midpoint at t = 0.5 of quadratic Bezier (shoulder, ctrl, paw_pos)
    let mid = (
        0.25 * shoulder.0 + 0.5 * ctrl_x + 0.25 * paw_pos.0,
        0.25 * shoulder.1 + 0.5 * ctrl_y + 0.25 * paw_pos.1,
    );
    emit(AnalyticPrimitive::Capsule {
        a: shoulder,
        b: mid,
        radius: 8.4,
    });
    emit(AnalyticPrimitive::Capsule {
        a: mid,
        b: paw_pos,
        radius: 8.4,
    });

    if strike_impulse > 0.12 {
        let ring_r = 12.9 + (1.0 - strike_impulse) * 7.5;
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
            rx: 12.0,
            ry: 9.5,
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
    let palette = pet.palette();
    let xf = vp.skia_transform();

    // 1. Swaying tail behind torso (+ tail-poke reaction sparkles)
    let tail_wag_u = (pet.tail_click_timer_secs / CLICK_REACTION_DURATION_SECS).clamp(0.0, 1.0);
    draw_tail(pixmap, &palette, layout.tail_bezier, tail_wag_u, xf);

    // 2. Seated KuroCat body, ears, breed markings, collar & bell
    draw_seated_cat_body(pixmap, &palette, layout.cat_cx, layout.head_cy, xf);

    // 3. Expressive eyes, blush cheeks, nose (+ boop ripple), mouth & whiskers
    let nose_boop_u = (pet.nose_click_timer_secs / CLICK_REACTION_DURATION_SECS).clamp(0.0, 1.0);
    let effective_expr = if nose_boop_u > 0.15 {
        PetExpression::Happy
    } else if tail_wag_u > 0.2 && pet.expression == PetExpression::Neutral {
        PetExpression::Surprised
    } else {
        pet.expression
    };
    draw_cat_face(
        pixmap,
        &palette,
        layout.cat_cx,
        layout.head_cy,
        pet.eye_closed_amount(),
        effective_expr,
        pet.cursor_position,
        nose_boop_u,
        tail_wag_u,
        xf,
    );

    // 4. Desk 65% compact keyboard + mouse/trackpad
    let kb_rect = layout
        .keyboard_rect
        .unwrap_or(DesignRect::new(84.0, 222.0, 164.0, 54.0));
    let pressed_slots = draw_compact_65_keyboard(
        pixmap,
        &palette,
        kb_rect,
        main.white_keyboard,
        &pet.pressed_keys,
        false,
        xf,
    );

    let mp_rect = layout
        .mouse_pad_rect
        .unwrap_or(DesignRect::new(22.0, 226.0, 56.0, 50.0));
    let pointer_anchor = draw_mouse_or_trackpad(
        pixmap,
        &palette,
        mp_rect,
        main.white_keyboard,
        main.trackpad_enabled,
        pet.cursor_position,
        xf,
    );

    // 5. Dynamic left & right forepaws (key strikes + smooth cursor tracking)
    draw_main_forepaws(
        pixmap,
        &palette,
        layout.cat_cx,
        kb_rect,
        pointer_anchor,
        &pressed_slots,
        pet,
        xf,
    );

    // 6. Optional speech bubble above head
    if let Some(bubble) = &pet.active_bubble {
        draw_speech_bubble(
            pixmap,
            text_engine,
            bubble,
            layout.cat_cx,
            (layout.head_cy - 44.0).max(56.0),
            &palette,
            vp,
        );
    }

    // 7. Optional name tag or inline-chat composer bar
    if let Some(compose) = &main.inline_chat {
        draw_inline_chat_overlay(pixmap, text_engine, compose, &palette, vp);
    } else if let Some(label) = main
        .name_tag
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        draw_name_tag_pill(pixmap, text_engine, label, layout.cat_cx, &palette, vp);
    }

    // 8. Apply overall pet opacity uniformly across premultiplied pixels (zero internal overlap bleed)
    let opacity = if pet.opacity.is_finite() {
        pet.opacity.clamp(0.2, 1.0)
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
    let palette = guest.palette();
    let xf = vp.skia_transform();

    // 1. Background stage prop under seated guest cat (Cushion / Scratcher)
    draw_guest_under_prop(pixmap, &palette, layout.cat_cx, guest.prop, xf);

    // 2. Swaying tail behind torso
    draw_tail(pixmap, &palette, layout.tail_bezier, 0.0, xf);

    // 3. Seated KuroCat body, ears, breed markings, collar & bell
    draw_seated_cat_body(pixmap, &palette, layout.cat_cx, layout.head_cy, xf);

    // 4. Expressive guest face
    let blink_closed = blink_closure_from_phase(guest.blink_phase);
    let expr = if guest.chat_bubble.is_some() {
        PetExpression::Happy
    } else {
        PetExpression::Neutral
    };
    draw_cat_face(
        pixmap,
        &palette,
        layout.cat_cx,
        layout.head_cy,
        blink_closed,
        expr,
        [0.5, 0.5],
        0.0,
        0.0,
        xf,
    );

    // 5. Foreground companion prop (Keyboard / Book / Cafe) & guest forepaws
    draw_guest_foreground_prop_and_paws(
        pixmap,
        &palette,
        layout,
        guest,
        guest_scene.white_keyboard,
        xf,
    );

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
            layout.cat_cx,
            (layout.head_cy - 44.0).max(56.0),
            &palette,
            vp,
        );
    }

    // 8. Optional inline-chat composer or friend nickname pill
    if let Some(compose) = &guest_scene.inline_chat {
        draw_inline_chat_overlay(pixmap, text_engine, compose, &palette, vp);
    } else if guest_scene.show_name_tag && !guest.nick.trim().is_empty() {
        draw_name_tag_pill(
            pixmap,
            text_engine,
            guest.nick.trim(),
            layout.cat_cx,
            &palette,
            vp,
        );
    }

    let opacity = if guest_scene.opacity.is_finite() {
        guest_scene.opacity.clamp(0.2, 1.0)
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
// Tail & Reaction Wag
// ---------------------------------------------------------------------------

fn draw_tail(
    pixmap: &mut Pixmap,
    palette: &BreedPalette,
    pts: [(f32, f32); 4],
    tail_wag_u: f32,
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

    stroke_path(
        pixmap,
        &tail_path,
        palette.outline,
        15.8,
        LineCap::Round,
        xf,
    );
    stroke_path(pixmap, &tail_path, tail_fur, 11.4, LineCap::Round, xf);

    // Breed-specific tail markings (Tabby rings / Calico patches)
    match palette.pattern {
        BreedPattern::Tabby => {
            for &t in &[0.42_f32, 0.64, 0.84] {
                let c = eval_cubic(pts, t);
                fill_ellipse(pixmap, c.0, c.1, 5.4, 3.3, palette.fur_secondary, xf);
            }
            let tip = pts[3];
            fill_circle(pixmap, tip.0, tip.1, 5.5, palette.fur_secondary, xf);
        }
        BreedPattern::Calico => {
            let mid = eval_cubic(pts, 0.56);
            fill_circle(pixmap, mid.0, mid.1, 5.6, palette.fur_secondary, xf);
            let tip = pts[3];
            fill_circle(pixmap, tip.0, tip.1, 5.6, palette.fur_patch_alt, xf);
        }
        BreedPattern::Tuxedo => {
            let tip = pts[3];
            fill_circle(pixmap, tip.0, tip.1, 4.6, palette.belly_muzzle, xf);
        }
        _ => {}
    }

    // Tail-poke reaction wag marks near tip
    if tail_wag_u > 0.08 {
        let tip = pts[3];
        let alpha = (tail_wag_u * 235.0).round() as u8;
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
// Seated Cat Silhouette, Ears, Breed Markings & Collar
// ---------------------------------------------------------------------------

fn draw_seated_cat_body(
    pixmap: &mut Pixmap,
    palette: &BreedPalette,
    cx: f32,
    head_cy: f32,
    xf: Transform,
) {
    // 1. Grounded hind paws peeking out at seated base
    let hind_paw_color = match palette.pattern {
        BreedPattern::Tuxedo => palette.belly_muzzle,
        BreedPattern::Siamese => palette.fur_secondary,
        _ => palette.fur_primary,
    };
    for &sign in &[-1.0_f32, 1.0] {
        let fx = cx + sign * 36.0;
        let fy = 219.0;
        fill_and_stroke_ellipse(
            pixmap,
            fx,
            fy,
            14.5,
            9.8,
            hind_paw_color,
            palette.outline,
            2.1,
            xf,
        );
    }

    // 2. Plump chubby seated torso
    if let Some(torso_path) = build_torso_path(cx) {
        fill_path(pixmap, &torso_path, palette.fur_primary, xf);
        draw_torso_breed_markings(pixmap, palette, cx, xf);
        stroke_path(
            pixmap,
            &torso_path,
            palette.outline,
            2.3,
            LineCap::Round,
            xf,
        );
    }

    // 3. Signature collar & golden bell at neck seam
    draw_collar_and_bell(pixmap, palette, cx, head_cy + 33.5, xf);

    // 4. Cat ears (drawn behind upper head crown so ear bases blend seamlessly, then outlined)
    draw_cat_ears(pixmap, palette, cx, head_cy, xf);

    // 5. Chubby rounded cat head & breed facial markings
    if let Some(head_path) = build_head_path(cx, head_cy) {
        fill_path(pixmap, &head_path, palette.fur_primary, xf);
        draw_head_breed_markings(pixmap, palette, cx, head_cy, xf);
        stroke_path(pixmap, &head_path, palette.outline, 2.3, LineCap::Round, xf);
    }
}

fn build_torso_path(cx: f32) -> Option<Path> {
    let mut pb = PathBuilder::new();
    pb.move_to(cx - 34.0, 144.0);
    pb.cubic_to(cx - 50.0, 162.0, cx - 56.0, 194.0, cx - 44.0, 218.0);
    pb.cubic_to(cx - 24.0, 226.0, cx + 24.0, 226.0, cx + 44.0, 218.0);
    pb.cubic_to(cx + 56.0, 194.0, cx + 50.0, 162.0, cx + 34.0, 144.0);
    pb.close();
    pb.finish()
}

fn build_head_path(cx: f32, cy: f32) -> Option<Path> {
    // Classic mochi-cheek cat head (slightly wider & softer at lower cheeks)
    let mut pb = PathBuilder::new();
    pb.move_to(cx, cy - 35.0);
    pb.cubic_to(
        cx + 31.0,
        cy - 35.0,
        cx + 47.5,
        cy - 15.0,
        cx + 47.5,
        cy + 5.0,
    );
    pb.cubic_to(cx + 47.5, cy + 25.5, cx + 28.0, cy + 36.0, cx, cy + 36.0);
    pb.cubic_to(
        cx - 28.0,
        cy + 36.0,
        cx - 47.5,
        cy + 25.5,
        cx - 47.5,
        cy + 5.0,
    );
    pb.cubic_to(cx - 47.5, cy - 15.0, cx - 31.0, cy - 35.0, cx, cy - 35.0);
    pb.close();
    pb.finish()
}

fn draw_cat_ears(
    pixmap: &mut Pixmap,
    palette: &BreedPalette,
    cx: f32,
    head_cy: f32,
    xf: Transform,
) {
    for (idx, &sign) in [-1.0_f32, 1.0].iter().enumerate() {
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

        let mut outer = PathBuilder::new();
        outer.move_to(cx + sign * 42.0, head_cy - 11.0);
        outer.cubic_to(
            cx + sign * 45.0,
            head_cy - 28.0,
            cx + sign * 41.0,
            head_cy - 48.0,
            cx + sign * 34.0,
            head_cy - 50.0,
        );
        outer.cubic_to(
            cx + sign * 25.0,
            head_cy - 51.0,
            cx + sign * 14.0,
            head_cy - 37.0,
            cx + sign * 10.0,
            head_cy - 28.0,
        );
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

        // Soft inner ear pinna
        let mut inner = PathBuilder::new();
        inner.move_to(cx + sign * 36.5, head_cy - 16.0);
        inner.quad_to(
            cx + sign * 37.0,
            head_cy - 38.0,
            cx + sign * 32.5,
            head_cy - 41.5,
        );
        inner.quad_to(
            cx + sign * 22.0,
            head_cy - 35.0,
            cx + sign * 17.5,
            head_cy - 26.5,
        );
        inner.close();
        if let Some(inner_path) = inner.finish() {
            fill_path(pixmap, &inner_path, palette.inner_ear, xf);
        }
    }
}

fn draw_torso_breed_markings(pixmap: &mut Pixmap, palette: &BreedPalette, cx: f32, xf: Transform) {
    match palette.pattern {
        BreedPattern::Solid => {
            fill_ellipse(pixmap, cx, 184.0, 23.0, 26.0, palette.belly_muzzle, xf);
        }
        BreedPattern::Bicolor => {
            fill_ellipse(pixmap, cx, 185.0, 28.0, 29.0, palette.belly_muzzle, xf);
        }
        BreedPattern::Tabby => {
            fill_ellipse(pixmap, cx, 187.0, 24.0, 27.0, palette.belly_muzzle, xf);
            // Side tiger stripes
            for &sign in &[-1.0_f32, 1.0] {
                for &(dy, w) in &[(168.0_f32, 11.0_f32), (182.0, 13.0), (196.0, 11.0)] {
                    fill_ellipse(
                        pixmap,
                        cx + sign * 39.0,
                        dy,
                        w,
                        3.2,
                        palette.fur_secondary,
                        xf,
                    );
                }
            }
        }
        BreedPattern::Calico => {
            // Asymmetric calico body patches (ginger right hip + charcoal left shoulder)
            fill_ellipse(
                pixmap,
                cx - 33.0,
                173.0,
                15.0,
                18.0,
                palette.fur_patch_alt,
                xf,
            );
            fill_ellipse(
                pixmap,
                cx + 31.0,
                192.0,
                17.0,
                19.0,
                palette.fur_secondary,
                xf,
            );
        }
        BreedPattern::Tuxedo => {
            // Crisp white tuxedo dress-shirt chest bib
            let mut bib = PathBuilder::new();
            bib.move_to(cx - 21.0, 148.0);
            bib.quad_to(cx, 153.0, cx + 21.0, 148.0);
            bib.quad_to(cx + 26.0, 198.0, cx, 212.0);
            bib.quad_to(cx - 26.0, 198.0, cx - 21.0, 148.0);
            bib.close();
            if let Some(p) = bib.finish() {
                fill_path(pixmap, &p, palette.belly_muzzle, xf);
            }
        }
        BreedPattern::Siamese => {
            fill_ellipse(pixmap, cx, 186.0, 27.0, 26.0, palette.belly_muzzle, xf);
        }
    }
}

fn draw_head_breed_markings(
    pixmap: &mut Pixmap,
    palette: &BreedPalette,
    cx: f32,
    cy: f32,
    xf: Transform,
) {
    match palette.pattern {
        BreedPattern::Solid => {
            // Subtle crown sheen & soft muzzle highlight
            fill_ellipse(
                pixmap,
                cx,
                cy - 23.0,
                18.0,
                5.5,
                with_alpha(palette.fur_secondary, 170),
                xf,
            );
            fill_ellipse(pixmap, cx, cy + 16.5, 16.0, 11.0, palette.belly_muzzle, xf);
        }
        BreedPattern::Bicolor => {
            // Ragdoll inverted-V bicolor mask over upper temples/cheeks leaving cream center blaze
            for &sign in &[-1.0_f32, 1.0] {
                let mut patch = PathBuilder::new();
                patch.move_to(cx + sign * 3.0, cy - 34.0);
                patch.cubic_to(
                    cx + sign * 29.0,
                    cy - 34.0,
                    cx + sign * 46.0,
                    cy - 14.0,
                    cx + sign * 44.0,
                    cy + 8.0,
                );
                patch.quad_to(cx + sign * 24.0, cy + 14.0, cx + sign * 11.0, cy - 4.0);
                patch.quad_to(cx + sign * 4.0, cy - 17.0, cx + sign * 3.0, cy - 34.0);
                patch.close();
                if let Some(p) = patch.finish() {
                    fill_path(pixmap, &p, palette.fur_secondary, xf);
                }
            }
            fill_ellipse(pixmap, cx, cy + 16.0, 18.5, 12.5, palette.belly_muzzle, xf);
        }
        BreedPattern::Tabby => {
            // Warm cream muzzle + classic 3 forehead tabby "M" stripes + cheek stripes
            fill_ellipse(pixmap, cx, cy + 17.0, 19.0, 12.0, palette.belly_muzzle, xf);
            for &(ox, top_y, bot_y, w) in &[
                (0.0_f32, cy - 31.0, cy - 15.0, 3.2_f32),
                (-9.5, cy - 29.0, cy - 16.0, 2.8),
                (9.5, cy - 29.0, cy - 16.0, 2.8),
            ] {
                draw_line(
                    pixmap,
                    (cx + ox, top_y),
                    (cx + ox * 0.72, bot_y),
                    palette.fur_secondary,
                    w,
                    xf,
                );
            }
            for &sign in &[-1.0_f32, 1.0] {
                draw_line(
                    pixmap,
                    (cx + sign * 34.0, cy + 4.0),
                    (cx + sign * 43.0, cy + 2.0),
                    palette.fur_secondary,
                    2.4,
                    xf,
                );
                draw_line(
                    pixmap,
                    (cx + sign * 33.0, cy + 10.0),
                    (cx + sign * 42.0, cy + 10.5),
                    palette.fur_secondary,
                    2.4,
                    xf,
                );
            }
        }
        BreedPattern::Calico => {
            // Ginger forehead/left-temple patch + dark charcoal right-temple patch
            fill_ellipse(
                pixmap,
                cx - 25.0,
                cy - 18.0,
                19.0,
                14.5,
                palette.fur_secondary,
                xf,
            );
            fill_ellipse(
                pixmap,
                cx + 26.0,
                cy - 17.0,
                18.0,
                15.0,
                palette.fur_patch_alt,
                xf,
            );
        }
        BreedPattern::Tuxedo => {
            // Crisp white muzzle/blaze triangle
            let mut blaze = PathBuilder::new();
            blaze.move_to(cx, cy + 1.0);
            blaze.quad_to(cx + 22.0, cy + 18.0, cx + 18.0, cy + 33.0);
            blaze.quad_to(cx, cy + 36.0, cx - 18.0, cy + 33.0);
            blaze.quad_to(cx - 22.0, cy + 18.0, cx, cy + 1.0);
            blaze.close();
            if let Some(p) = blaze.finish() {
                fill_path(pixmap, &p, palette.belly_muzzle, xf);
            }
        }
        BreedPattern::Siamese => {
            // Classic Siamese seal-point oval mask across eyes & nose
            fill_ellipse(pixmap, cx, cy + 5.0, 32.0, 21.0, palette.fur_secondary, xf);
        }
    }
}

fn draw_collar_and_bell(
    pixmap: &mut Pixmap,
    palette: &BreedPalette,
    cx: f32,
    y: f32,
    xf: Transform,
) {
    let mut strap = PathBuilder::new();
    strap.move_to(cx - 29.0, y - 2.0);
    strap.quad_to(cx, y + 6.5, cx + 29.0, y - 2.0);
    if let Some(p) = strap.finish() {
        stroke_path(pixmap, &p, palette.outline, 6.8, LineCap::Round, xf);
        stroke_path(pixmap, &p, palette.collar_accent, 4.4, LineCap::Round, xf);
    }

    // Tiny golden bell
    let bell_y = y + 4.8;
    fill_and_stroke_circle(
        pixmap,
        cx,
        bell_y,
        5.2,
        [0xFF, 0xD8, 0x59, 0xFF],
        palette.outline,
        1.5,
        xf,
    );
    fill_circle(pixmap, cx, bell_y + 1.4, 1.4, palette.outline, xf);
}

// ---------------------------------------------------------------------------
// Expressive Face (Eyes, Blush, Nose, Whiskers & Mouth)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn draw_cat_face(
    pixmap: &mut Pixmap,
    palette: &BreedPalette,
    cx: f32,
    head_cy: f32,
    blink_closed: f32,
    expression: PetExpression,
    cursor_pos: [f32; 2],
    nose_boop_u: f32,
    tail_wag_u: f32,
    xf: Transform,
) {
    let eye_y = head_cy + 0.5;
    let blush_alpha =
        if matches!(expression, PetExpression::Happy | PetExpression::Love) || nose_boop_u > 0.05 {
            122_u8
        } else {
            80_u8
        };

    // Rosy blush cheeks
    for &sign in &[-1.0_f32, 1.0] {
        fill_ellipse(
            pixmap,
            cx + sign * 31.5,
            head_cy + 13.0,
            8.5,
            4.8,
            [0xFF, 0x82, 0xA4, blush_alpha],
            xf,
        );
    }

    // Gaze offset from smoothed cursor position
    let gaze_x = (cursor_pos[0].clamp(0.0, 1.0) - 0.5) * 4.4;
    let gaze_y = (cursor_pos[1].clamp(0.0, 1.0) - 0.5) * 2.8;

    // Left & right eyes
    for (idx, &sign) in [-1.0_f32, 1.0].iter().enumerate() {
        let ex = cx + sign * 20.5;
        let is_right_eye = idx == 1;
        draw_single_eye(
            pixmap,
            palette,
            ex,
            eye_y,
            sign,
            is_right_eye,
            blink_closed,
            expression,
            (gaze_x, gaze_y),
            xf,
        );
    }

    // Cozy floating sleep "z" when Sleepy
    if expression == PetExpression::Sleepy {
        let z_col = with_alpha(palette.collar_accent, 215);
        draw_tiny_z(pixmap, cx + 38.0, head_cy - 22.0, 5.5, z_col, xf);
        draw_tiny_z(pixmap, cx + 46.0, head_cy - 31.0, 7.5, z_col, xf);
    }

    // Nose (+ optional nose-boop ripple ring)
    let nose_x = cx;
    let nose_y = head_cy + 12.0;
    if nose_boop_u > 0.05 {
        let ring_r = 7.0 + (1.0 - nose_boop_u) * 9.0;
        let ring_a = (nose_boop_u * 210.0).round() as u8;
        stroke_circle(
            pixmap,
            nose_x,
            nose_y,
            ring_r,
            with_alpha([0xFF, 0x94, 0xB8, 0xFF], ring_a),
            1.8,
            xf,
        );
    }
    draw_nose_and_mouth(pixmap, palette, nose_x, nose_y, expression, tail_wag_u, xf);

    // Delicate cheek whiskers
    let whisker_col = with_alpha(palette.outline, 195);
    for &sign in &[-1.0_f32, 1.0] {
        draw_line(
            pixmap,
            (cx + sign * 35.0, head_cy + 11.0),
            (cx + sign * 50.0, head_cy + 8.5),
            whisker_col,
            1.4,
            xf,
        );
        draw_line(
            pixmap,
            (cx + sign * 35.0, head_cy + 15.5),
            (cx + sign * 49.5, head_cy + 17.5),
            whisker_col,
            1.4,
            xf,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_single_eye(
    pixmap: &mut Pixmap,
    palette: &BreedPalette,
    ex: f32,
    ey: f32,
    side_sign: f32,
    is_right_eye: bool,
    blink_closed: f32,
    expression: PetExpression,
    gaze: (f32, f32),
    xf: Transform,
) {
    let arc_stroke = if is_dark_coat(palette.fur_primary) {
        palette.eyes
    } else {
        [0x23, 0x22, 0x28, 0xFF]
    };

    // Happy / Wink upturned smiling arc
    if expression == PetExpression::Happy || (expression == PetExpression::Wink && is_right_eye) {
        let mut pb = PathBuilder::new();
        pb.move_to(ex - 10.5, ey + 2.5);
        pb.quad_to(ex, ey - 7.5, ex + 10.5, ey + 2.5);
        if let Some(p) = pb.finish() {
            stroke_path(pixmap, &p, arc_stroke, 2.8, LineCap::Round, xf);
        }
        return;
    }

    // Squint (> <) chevrons
    if expression == PetExpression::Squint {
        let mut pb = PathBuilder::new();
        if side_sign < 0.0 {
            pb.move_to(ex - 9.0, ey - 4.5);
            pb.line_to(ex + 7.5, ey + 0.5);
            pb.line_to(ex - 9.0, ey + 5.5);
        } else {
            pb.move_to(ex + 9.0, ey - 4.5);
            pb.line_to(ex - 7.5, ey + 0.5);
            pb.line_to(ex + 9.0, ey + 5.5);
        }
        if let Some(p) = pb.finish() {
            stroke_path(pixmap, &p, arc_stroke, 2.6, LineCap::Round, xf);
        }
        return;
    }

    let effective_close = if expression == PetExpression::Sleepy {
        blink_closed.max(0.66)
    } else {
        blink_closed
    };

    // Fully closed blink arc
    if effective_close >= 0.86 {
        let mut pb = PathBuilder::new();
        pb.move_to(ex - 10.5, ey - 0.5);
        pb.quad_to(ex, ey + 5.0, ex + 10.5, ey - 0.5);
        if let Some(p) = pb.finish() {
            stroke_path(pixmap, &p, arc_stroke, 2.7, LineCap::Round, xf);
        }
        return;
    }

    let scale_mul = if expression == PetExpression::Surprised {
        1.14
    } else {
        1.0
    };
    let rx = 11.4 * scale_mul;
    let ry = (10.6 * scale_mul * (1.0 - effective_close * 0.82)).max(2.2);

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

    // Lower iris lighter crescent glow
    fill_ellipse(
        pixmap,
        ex + gaze.0 * 0.4,
        ey + ry * 0.25,
        rx * 0.72,
        ry * 0.52,
        lighten_rgba(palette.eyes, 36),
        xf,
    );

    // Pupil (contracted when Surprised)
    let pupil_rx = if expression == PetExpression::Surprised {
        3.4
    } else {
        5.4
    };
    let pupil_ry = (ry
        * if expression == PetExpression::Surprised {
            0.56
        } else {
            0.78
        })
    .max(1.8);
    fill_ellipse(
        pixmap,
        ex + gaze.0,
        ey + gaze.1 * 0.7,
        pupil_rx,
        pupil_ry,
        [0x12, 0x13, 0x18, 0xFF],
        xf,
    );

    if expression == PetExpression::Love {
        // Adorable pink heart highlight inside iris
        draw_mini_heart(
            pixmap,
            ex - 2.6 + gaze.0 * 0.4,
            ey - 2.8 + gaze.1 * 0.4,
            4.2,
            [0xFF, 0x7A, 0xAA, 0xFF],
            xf,
        );
    } else {
        // Crisp primary & secondary white specular catchlights
        fill_circle(
            pixmap,
            ex - 3.6 + gaze.0 * 0.35,
            ey - ry * 0.32 + gaze.1 * 0.35,
            2.7,
            [0xFF, 0xFF, 0xFF, 0xFF],
            xf,
        );
        fill_circle(
            pixmap,
            ex + 3.4 + gaze.0 * 0.35,
            ey + ry * 0.28 + gaze.1 * 0.35,
            1.35,
            [0xFF, 0xFF, 0xFF, 0xE8],
            xf,
        );
    }

    // Angry slanted brow
    if expression == PetExpression::Angry {
        draw_line(
            pixmap,
            (ex - side_sign * 10.5, ey - ry + 2.0),
            (ex + side_sign * 10.5, ey - ry - 4.0),
            arc_stroke,
            3.0,
            xf,
        );
    } else if expression == PetExpression::Sleepy {
        // Heavy droopy upper eyelid line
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

fn draw_nose_and_mouth(
    pixmap: &mut Pixmap,
    palette: &BreedPalette,
    nx: f32,
    ny: f32,
    expression: PetExpression,
    tail_wag_u: f32,
    xf: Transform,
) {
    // Rounded inverted-triangle cat nose
    let mut nose = PathBuilder::new();
    nose.move_to(nx - 4.3, ny - 2.3);
    nose.quad_to(nx, ny - 3.5, nx + 4.3, ny - 2.3);
    nose.quad_to(nx + 3.0, ny + 2.2, nx, ny + 3.4);
    nose.quad_to(nx - 3.0, ny + 2.2, nx - 4.3, ny - 2.3);
    nose.close();
    if let Some(p) = nose.finish() {
        fill_path(pixmap, &p, palette.nose_paw_pads, xf);
    }
    fill_ellipse(
        pixmap,
        nx - 1.1,
        ny - 1.2,
        1.4,
        0.8,
        [0xFF, 0xFF, 0xFF, 0x90],
        xf,
    );

    let mouth_stroke =
        if is_dark_coat(palette.fur_primary) && palette.pattern != BreedPattern::Tuxedo {
            lighten_rgba(palette.outline, 45)
        } else {
            palette.outline
        };

    if expression == PetExpression::Surprised || tail_wag_u > 0.25 {
        // Cute surprised "o" mouth
        fill_and_stroke_ellipse(
            pixmap,
            nx,
            ny + 7.2,
            3.6,
            4.2,
            [0xEC, 0x7A, 0x92, 0xFF],
            mouth_stroke,
            1.6,
            xf,
        );
    } else {
        // Classic "ω" cat mouth
        let mut mouth = PathBuilder::new();
        mouth.move_to(nx - 7.8, ny + 5.6);
        mouth.quad_to(nx - 3.8, ny + 9.4, nx, ny + 5.2);
        mouth.quad_to(nx + 3.8, ny + 9.4, nx + 7.8, ny + 5.6);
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
// 65% Compact Desk Keyboard, Mouse / Trackpad & Forepaws
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct PressedKeyVisual {
    center_x: f32,
    center_y: f32,
    is_left_half: bool,
}

fn draw_compact_65_keyboard(
    pixmap: &mut Pixmap,
    palette: &BreedPalette,
    rect: DesignRect,
    white_keyboard: bool,
    pressed_keys: &BTreeSet<String>,
    guest_ambient_glow: bool,
    xf: Transform,
) -> Vec<PressedKeyVisual> {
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

    // Subtle lower chassis bevel + top plate
    fill_rounded_rect(
        pixmap,
        DesignRect::new(rect.x, rect.y + 2.5, rect.w, rect.h),
        7.5,
        case_base,
        xf,
    );
    fill_and_stroke_rounded_rect(pixmap, rect, 7.5, case_top, case_border, 1.8, xf);

    // Resolve held key IDs to (row, col) slots on the 5x15 65% matrix
    let mut active_slots = BTreeSet::new();
    for key_id in pressed_keys {
        active_slots.insert(resolve_65_key_slot(key_id));
    }
    if guest_ambient_glow && active_slots.is_empty() {
        active_slots.insert((2, 4));
        active_slots.insert((2, 9));
    }

    // 5 rows of compact 65% keycaps (row 4 features a wide center spacebar)
    let pad_x = 5.5;
    let pad_y = 5.0;
    let inner_w = rect.w - pad_x * 2.0;
    let inner_h = rect.h - pad_y * 2.0;
    let rows = 5_usize;
    let cols = 15_usize;
    let gap = 1.6_f32;
    let row_h = (inner_h - gap * ((rows - 1) as f32)) / (rows as f32);
    let unit_w = (inner_w - gap * ((cols - 1) as f32)) / (cols as f32);

    let mut pressed_visuals = Vec::new();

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
                if is_pressed {
                    pressed_visuals.push(PressedKeyVisual {
                        center_x: kx0 + unit_w * 0.5,
                        center_y: ky0 + row_h * 0.5,
                        is_left_half: c < 7,
                    });
                }
            }
        } else {
            // Bottom row: 3 left mods (cols 0..3), 6-unit Spacebar (cols 3..9), 6 right mods/arrows (cols 9..15)
            let spans: &[(usize, usize)] = &[
                (0, 1),
                (1, 1),
                (2, 1),
                (3, 6), // Spacebar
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
                if is_pressed {
                    let cx_key = kx0 + kw * 0.5;
                    pressed_visuals.push(PressedKeyVisual {
                        center_x: cx_key,
                        center_y: ky0 + row_h * 0.5,
                        is_left_half: start_c < 7,
                    });
                }
            }
        }
    }

    pressed_visuals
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

fn draw_mouse_or_trackpad(
    pixmap: &mut Pixmap,
    palette: &BreedPalette,
    pad_rect: DesignRect,
    white_theme: bool,
    trackpad_enabled: bool,
    cursor_pos: [f32; 2],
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
            6.2,
            with_alpha(palette.collar_accent, 115),
            xf,
        );
        fill_circle(pixmap, tx, ty, 3.0, palette.collar_accent, xf);
        (tx, ty)
    } else {
        // Cozy dark mousepad mat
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
        // Scroll wheel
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

#[allow(clippy::too_many_arguments)]
fn draw_main_forepaws(
    pixmap: &mut Pixmap,
    palette: &BreedPalette,
    cat_cx: f32,
    kb_rect: DesignRect,
    pointer_anchor: (f32, f32),
    pressed_slots: &[PressedKeyVisual],
    pet: &PetState,
    xf: Transform,
) {
    let left_shoulder = (cat_cx - 34.0, 170.0);
    let right_shoulder = (cat_cx + 34.0, 170.0);

    let left_strike_u = (pet.left_paw_timer_secs / PAW_STRIKE_DURATION_SECS).clamp(0.0, 1.0);
    let right_strike_u = (pet.right_paw_timer_secs / PAW_STRIKE_DURATION_SECS).clamp(0.0, 1.0);

    // Screen-left paw: strikes left-side keyboard key on active strike, else tracks mouse/trackpad!
    let left_target = if left_strike_u > 0.02 {
        let key_pt = pressed_slots
            .iter()
            .find(|k| k.is_left_half)
            .or_else(|| pressed_slots.first())
            .map(|k| (k.center_x, k.center_y))
            .unwrap_or((kb_rect.x + kb_rect.w * 0.30, kb_rect.y + kb_rect.h * 0.52));
        let blend = (left_strike_u * PI).sin().max(0.45);
        (
            pointer_anchor.0 + (key_pt.0 - pointer_anchor.0) * blend,
            pointer_anchor.1 + (key_pt.1 - pointer_anchor.1) * blend,
        )
    } else {
        pointer_anchor
    };

    // Screen-right paw: strikes right-side keyboard key on active strike, else rests poised on upper-right edge
    let right_idle = (kb_rect.x + kb_rect.w * 0.77, kb_rect.y + 4.0);
    let right_target = if right_strike_u > 0.02 {
        let key_pt = pressed_slots
            .iter()
            .rev()
            .find(|k| !k.is_left_half)
            .or_else(|| pressed_slots.last())
            .map(|k| (k.center_x, k.center_y))
            .unwrap_or((kb_rect.x + kb_rect.w * 0.68, kb_rect.y + kb_rect.h * 0.52));
        let blend = (right_strike_u * PI).sin().max(0.5);
        (
            right_idle.0 + (key_pt.0 - right_idle.0) * blend,
            right_idle.1 + (key_pt.1 - right_idle.1) * blend,
        )
    } else {
        right_idle
    };

    draw_cat_arm_and_paw(
        pixmap,
        palette,
        left_shoulder,
        left_target,
        left_strike_u,
        xf,
    );
    draw_cat_arm_and_paw(
        pixmap,
        palette,
        right_shoulder,
        right_target,
        right_strike_u,
        xf,
    );
}

fn draw_cat_arm_and_paw(
    pixmap: &mut Pixmap,
    palette: &BreedPalette,
    shoulder: (f32, f32),
    paw_pos: (f32, f32),
    strike_impulse: f32,
    xf: Transform,
) {
    let mid_x = (shoulder.0 + paw_pos.0) * 0.5 + (paw_pos.0 - shoulder.0) * 0.16;
    let mid_y = (shoulder.1 + paw_pos.1) * 0.5 - 6.0;

    let mut arm = PathBuilder::new();
    arm.move_to(shoulder.0, shoulder.1);
    arm.quad_to(mid_x, mid_y, paw_pos.0, paw_pos.1);
    if let Some(arm_path) = arm.finish() {
        stroke_path(pixmap, &arm_path, palette.outline, 16.5, LineCap::Round, xf);
        stroke_path(
            pixmap,
            &arm_path,
            palette.fur_primary,
            12.2,
            LineCap::Round,
            xf,
        );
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

    let squash = 1.0 + strike_impulse * 0.14;
    fill_and_stroke_ellipse(
        pixmap,
        paw_pos.0,
        paw_pos.1,
        10.5 * squash,
        8.2 / squash.sqrt(),
        paw_color,
        palette.outline,
        2.0,
        xf,
    );

    // Cute toe creases
    let crease_col = with_alpha(palette.outline, 175);
    draw_line(
        pixmap,
        (paw_pos.0 - 3.2, paw_pos.1 + 2.0),
        (paw_pos.0 - 3.6, paw_pos.1 + 6.2),
        crease_col,
        1.3,
        xf,
    );
    draw_line(
        pixmap,
        (paw_pos.0 + 3.2, paw_pos.1 + 2.0),
        (paw_pos.0 + 3.6, paw_pos.1 + 6.2),
        crease_col,
        1.3,
        xf,
    );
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
            // Plush tufted cat cushion strictly inside central stage (x: 93..222, y: 202..242)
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
    palette: &BreedPalette,
    layout: &SceneLayout,
    guest: &GuestPetState,
    white_keyboard: bool,
    xf: Transform,
) {
    let cx = layout.cat_cx;
    let left_shoulder = (cx - 33.0, 170.0);
    let right_shoulder = (cx + 33.0, 170.0);

    match guest.prop {
        CompanionProp::Pure => {
            // Prop-free seated cat with subtle alternating paw-tap on remote v_key pulses!
            let pure_alpha = guest.pure_tap_alpha();
            let (left_dy, left_pulse, right_dy, right_pulse) = if pure_alpha > 0.0 {
                let lift = (pure_alpha * PI).sin() * 6.5;
                match guest.pure_paw_side {
                    PawSide::Left => (lift, pure_alpha, 0.0, 0.0),
                    PawSide::Right => (0.0, 0.0, lift, pure_alpha),
                }
            } else {
                (0.0, 0.0, 0.0, 0.0)
            };

            draw_cat_arm_and_paw(
                pixmap,
                palette,
                left_shoulder,
                (cx - 19.0, 219.0 + left_dy),
                left_pulse,
                xf,
            );
            draw_cat_arm_and_paw(
                pixmap,
                palette,
                right_shoulder,
                (cx + 19.0, 219.0 + right_dy),
                right_pulse,
                xf,
            );
        }
        CompanionProp::Keyboard => {
            let kb_rect = layout
                .keyboard_rect
                .unwrap_or(DesignRect::new(75.5, 222.0, 164.0, 54.0));
            let empty = BTreeSet::new();
            let typing_active = guest.is_typing_badge_visible();
            let _ = draw_compact_65_keyboard(
                pixmap,
                palette,
                kb_rect,
                white_keyboard,
                &empty,
                typing_active,
                xf,
            );
            let bob = if typing_active {
                (guest.typing_badge_timer_secs * 18.0).sin() * 3.0
            } else {
                0.0
            };
            draw_cat_arm_and_paw(
                pixmap,
                palette,
                left_shoulder,
                (cx - 24.0, kb_rect.y + 16.0 + bob.max(0.0)),
                0.0,
                xf,
            );
            draw_cat_arm_and_paw(
                pixmap,
                palette,
                right_shoulder,
                (cx + 24.0, kb_rect.y + 16.0 + (-bob).max(0.0)),
                0.0,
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
            draw_cat_arm_and_paw(pixmap, palette, left_shoulder, (cx - 24.0, 224.0), 0.0, xf);
            draw_cat_arm_and_paw(pixmap, palette, right_shoulder, (cx + 24.0, 224.0), 0.0, xf);
        }
        CompanionProp::Cafe => {
            draw_cat_arm_and_paw(pixmap, palette, left_shoulder, (cx - 22.0, 220.0), 0.0, xf);
            draw_cat_arm_and_paw(pixmap, palette, right_shoulder, (cx + 12.0, 220.0), 0.0, xf);
            // Cozy coaster & latte mug beside paws (x ~ cx+35, strictly left of typing badge at x=206)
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
        CompanionProp::Cushion | CompanionProp::Scratcher => {
            draw_cat_arm_and_paw(pixmap, palette, left_shoulder, (cx - 19.0, 219.0), 0.0, xf);
            draw_cat_arm_and_paw(pixmap, palette, right_shoulder, (cx + 19.0, 219.0), 0.0, xf);
        }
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

    // Mini vector keyboard icon on the left side of the pill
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

    // 3 animated lime dots with staggered bounce phase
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

    // Soft drop shadow
    fill_rounded_rect(
        pixmap,
        DesignRect::new(card.x, card.y + 2.2, card.w, card.h),
        11.0,
        [15, 23, 42, shadow_a],
        xf,
    );

    // Speech pointer triangle toward cat crown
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

    // Small prompt indicator dot on the left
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

    // Active IME preedit underline (clamped inside text_box horizontal bounds)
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

    // Insertion cursor caret bar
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
    // 4-segment cubic Bezier kappa approximation for an exact smooth ellipse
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
    if let Some(p) = build_ellipse_path(cx, cy, r, r) {
        stroke_path(pixmap, &p, stroke_rgba, stroke_w, LineCap::Round, xf);
    }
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
