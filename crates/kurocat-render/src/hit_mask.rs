//! CPU **Analytic Hit-Mask** rasterization and compact `Vec<LogicalRect>` coalescing (ADR 0007).
//!
//! Rasterizes a [`RenderScene`]'s analytic geometry directly onto a coarse logical tile bitset
//! (default 8×8 logical px) in `< 10 µs` with zero pixel readback, merges contiguous occupied
//! tiles horizontally into row spans, and coalesces matching spans vertically across adjacent rows
//! so `wl_surface.set_input_region` stays compact (typically 10–30 disjoint rectangles) while
//! keeping transparent background and corners 100% click-through.

use crate::cat_draw::{
    dist_sq_to_segment, for_each_scene_analytic_primitive, point_in_triangle_2d, DesignRect,
    ViewportTransform,
};
use crate::renderer::{LogicalRect, RenderScene};

/// Default logical tile granularity (in logical pixels) for compact **Analytic Hit-Mask** generation.
pub const DEFAULT_HIT_TILE_LOGICAL_PX: i32 = 8;

/// Minimum 8-bit rendered alpha (`0..=255`) treated as visible silhouette in headless verification tests.
pub const DEFAULT_HIT_ALPHA_THRESHOLD: u8 = 24;

/// Canonical design-space (`315 x 330`) analytic geometry primitive rasterized onto the tile bitset.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum AnalyticPrimitive {
    Ellipse {
        cx: f32,
        cy: f32,
        rx: f32,
        ry: f32,
    },
    RoundedRect {
        rect: DesignRect,
        radius: f32,
    },
    Capsule {
        a: (f32, f32),
        b: (f32, f32),
        radius: f32,
    },
    Triangle {
        pts: [(f32, f32); 3],
    },
}

#[derive(Debug, Clone, Copy)]
struct DesignAabb {
    min_x: f32,
    min_y: f32,
    max_x: f32,
    max_y: f32,
}

impl DesignAabb {
    #[inline]
    fn contains(&self, p: (f32, f32)) -> bool {
        p.0 >= self.min_x && p.0 <= self.max_x && p.1 >= self.min_y && p.1 <= self.max_y
    }
}

impl AnalyticPrimitive {
    #[inline]
    fn design_aabb(&self) -> DesignAabb {
        match *self {
            Self::Ellipse { cx, cy, rx, ry } => DesignAabb {
                min_x: cx - rx.max(0.0),
                min_y: cy - ry.max(0.0),
                max_x: cx + rx.max(0.0),
                max_y: cy + ry.max(0.0),
            },
            Self::RoundedRect { rect, .. } => DesignAabb {
                min_x: rect.x,
                min_y: rect.y,
                max_x: rect.x + rect.w.max(0.0),
                max_y: rect.y + rect.h.max(0.0),
            },
            Self::Capsule { a, b, radius } => {
                let r = radius.max(0.0);
                DesignAabb {
                    min_x: a.0.min(b.0) - r,
                    min_y: a.1.min(b.1) - r,
                    max_x: a.0.max(b.0) + r,
                    max_y: a.1.max(b.1) + r,
                }
            }
            Self::Triangle { pts } => DesignAabb {
                min_x: pts[0].0.min(pts[1].0).min(pts[2].0),
                min_y: pts[0].1.min(pts[1].1).min(pts[2].1),
                max_x: pts[0].0.max(pts[1].0).max(pts[2].0),
                max_y: pts[0].1.max(pts[1].1).max(pts[2].1),
            },
        }
    }

    #[inline]
    fn intersects_aabb(&self, b: DesignAabb) -> bool {
        match *self {
            Self::Ellipse { cx, cy, rx, ry } => {
                if rx <= 0.0 || ry <= 0.0 {
                    return false;
                }
                let ux = (cx.clamp(b.min_x, b.max_x) - cx) / rx;
                let uy = (cy.clamp(b.min_y, b.max_y) - cy) / ry;
                ux * ux + uy * uy <= 1.0
            }
            Self::RoundedRect { rect, radius } => {
                if rect.w <= 0.0 || rect.h <= 0.0 {
                    return false;
                }
                let rx0 = rect.x;
                let ry0 = rect.y;
                let rx1 = rect.x + rect.w;
                let ry1 = rect.y + rect.h;
                if b.max_x < rx0 || b.min_x > rx1 || b.max_y < ry0 || b.min_y > ry1 {
                    return false;
                }
                let r = radius.clamp(0.0, 0.5 * rect.w.min(rect.h));
                let ix0 = rx0 + r;
                let ix1 = rx1 - r;
                let iy0 = ry0 + r;
                let iy1 = ry1 - r;
                let dx = if b.max_x < ix0 {
                    ix0 - b.max_x
                } else if b.min_x > ix1 {
                    b.min_x - ix1
                } else {
                    0.0
                };
                let dy = if b.max_y < iy0 {
                    iy0 - b.max_y
                } else if b.min_y > iy1 {
                    b.min_y - iy1
                } else {
                    0.0
                };
                dx * dx + dy * dy <= r * r
            }
            Self::Capsule {
                a,
                b: seg_b,
                radius,
            } => {
                let r = radius.max(0.0);
                segment_aabb_dist_sq(a, seg_b, b) <= r * r
            }
            Self::Triangle { pts } => {
                if pts.iter().any(|&p| b.contains(p)) {
                    return true;
                }
                let corners = [
                    (b.min_x, b.min_y),
                    (b.max_x, b.min_y),
                    (b.min_x, b.max_y),
                    (b.max_x, b.max_y),
                ];
                if corners.iter().any(|&c| point_in_triangle_2d(c, pts)) {
                    return true;
                }
                segment_intersects_aabb(pts[0], pts[1], b)
                    || segment_intersects_aabb(pts[1], pts[2], b)
                    || segment_intersects_aabb(pts[2], pts[0], b)
            }
        }
    }
}

#[inline]
fn point_aabb_dist_sq(p: (f32, f32), b: DesignAabb) -> f32 {
    let dx = p.0 - p.0.clamp(b.min_x, b.max_x);
    let dy = p.1 - p.1.clamp(b.min_y, b.max_y);
    dx * dx + dy * dy
}

#[inline]
fn segment_intersects_aabb(a: (f32, f32), seg_b: (f32, f32), box_b: DesignAabb) -> bool {
    let dx = seg_b.0 - a.0;
    let dy = seg_b.1 - a.1;
    let mut t0 = 0.0_f32;
    let mut t1 = 1.0_f32;

    if dx.abs() <= 1e-7 {
        if a.0 < box_b.min_x || a.0 > box_b.max_x {
            return false;
        }
    } else {
        let inv = 1.0 / dx;
        let mut tx0 = (box_b.min_x - a.0) * inv;
        let mut tx1 = (box_b.max_x - a.0) * inv;
        if tx0 > tx1 {
            std::mem::swap(&mut tx0, &mut tx1);
        }
        t0 = t0.max(tx0);
        t1 = t1.min(tx1);
        if t0 > t1 {
            return false;
        }
    }

    if dy.abs() <= 1e-7 {
        if a.1 < box_b.min_y || a.1 > box_b.max_y {
            return false;
        }
    } else {
        let inv = 1.0 / dy;
        let mut ty0 = (box_b.min_y - a.1) * inv;
        let mut ty1 = (box_b.max_y - a.1) * inv;
        if ty0 > ty1 {
            std::mem::swap(&mut ty0, &mut ty1);
        }
        t0 = t0.max(ty0);
        t1 = t1.min(ty1);
        if t0 > t1 {
            return false;
        }
    }

    true
}

#[inline]
fn segment_aabb_dist_sq(a: (f32, f32), seg_b: (f32, f32), box_b: DesignAabb) -> f32 {
    if segment_intersects_aabb(a, seg_b, box_b) {
        return 0.0;
    }
    let mut best = point_aabb_dist_sq(a, box_b).min(point_aabb_dist_sq(seg_b, box_b));
    for corner in [
        (box_b.min_x, box_b.min_y),
        (box_b.max_x, box_b.min_y),
        (box_b.min_x, box_b.max_y),
        (box_b.max_x, box_b.max_y),
    ] {
        best = best.min(dist_sq_to_segment(corner, a, seg_b));
    }
    best
}

const INLINE_BITSET_WORDS: usize = 64;

#[inline]
fn bitset_is_set(words: &[u64], words_per_row: usize, row: usize, col: usize) -> bool {
    let word_idx = row * words_per_row + (col >> 6);
    (words[word_idx] & (1_u64 << (col & 63))) != 0
}

#[inline]
fn bitset_set(words: &mut [u64], words_per_row: usize, row: usize, col: usize) {
    let word_idx = row * words_per_row + (col >> 6);
    words[word_idx] |= 1_u64 << (col & 63);
}

/// Compute the compact, pairwise-disjoint logical click-through **Analytic Hit-Mask** for `scene`
/// strictly inside `[0, logical_w) x [0, logical_h)` using [`DEFAULT_HIT_TILE_LOGICAL_PX`] (8×8 tiles)
/// and zero pixel readback.
pub fn compute_analytic_hit_mask(
    scene: &RenderScene,
    logical_w: i32,
    logical_h: i32,
) -> Vec<LogicalRect> {
    compute_analytic_hit_mask_tiled(scene, logical_w, logical_h, DEFAULT_HIT_TILE_LOGICAL_PX)
}

/// Compute the compact, pairwise-disjoint logical click-through **Analytic Hit-Mask** for `scene`
/// strictly inside `[0, logical_w) x [0, logical_h)` at custom logical `tile_size_logical` (`1..=64`).
pub fn compute_analytic_hit_mask_tiled(
    scene: &RenderScene,
    logical_w: i32,
    logical_h: i32,
    tile_size_logical: i32,
) -> Vec<LogicalRect> {
    if logical_w <= 0 || logical_h <= 0 {
        return Vec::new();
    }

    let tile_step = tile_size_logical.clamp(1, 64);
    let cols = ((logical_w + tile_step - 1) / tile_step) as usize;
    let rows = ((logical_h + tile_step - 1) / tile_step) as usize;
    let words_per_row = cols.div_ceil(64);
    let total_words = rows * words_per_row;

    let mut inline_words = [0_u64; INLINE_BITSET_WORDS];
    let mut heap_words: Vec<u64>;
    let bitset: &mut [u64] = if total_words <= INLINE_BITSET_WORDS {
        &mut inline_words[..total_words]
    } else {
        heap_words = vec![0_u64; total_words];
        &mut heap_words
    };

    let lw_f = logical_w as f32;
    let lh_f = logical_h as f32;
    let vp = ViewportTransform::new(lw_f, lh_f, logical_w as u32, logical_h as u32);
    let inv_fit = 1.0 / vp.logical_fit;

    for_each_scene_analytic_primitive(scene, |prim| {
        let bounds = prim.design_aabb();
        let min_lx = bounds.min_x * vp.logical_fit + vp.logical_offset_x;
        let max_lx = bounds.max_x * vp.logical_fit + vp.logical_offset_x;
        let min_ly = bounds.min_y * vp.logical_fit + vp.logical_offset_y;
        let max_ly = bounds.max_y * vp.logical_fit + vp.logical_offset_y;

        if max_lx <= 0.0 || min_lx >= lw_f || max_ly <= 0.0 || min_ly >= lh_f {
            return;
        }

        let col0 = ((min_lx.floor() as i32).max(0) / tile_step) as usize;
        let col1 = (((max_lx.ceil() as i32).clamp(1, logical_w) + tile_step - 1) / tile_step)
            .min(cols as i32) as usize;
        let row0 = ((min_ly.floor() as i32).max(0) / tile_step) as usize;
        let row1 = (((max_ly.ceil() as i32).clamp(1, logical_h) + tile_step - 1) / tile_step)
            .min(rows as i32) as usize;

        for row in row0..row1 {
            let ly0 = (row as i32 * tile_step) as f32;
            let ly1 = ((row as i32 * tile_step + tile_step).min(logical_h)) as f32;
            let dy0 = (ly0 - vp.logical_offset_y) * inv_fit;
            let dy1 = (ly1 - vp.logical_offset_y) * inv_fit;

            for col in col0..col1 {
                if bitset_is_set(bitset, words_per_row, row, col) {
                    continue;
                }
                let lx0 = (col as i32 * tile_step) as f32;
                let lx1 = ((col as i32 * tile_step + tile_step).min(logical_w)) as f32;
                let tile_box = DesignAabb {
                    min_x: (lx0 - vp.logical_offset_x) * inv_fit,
                    min_y: dy0,
                    max_x: (lx1 - vp.logical_offset_x) * inv_fit,
                    max_y: dy1,
                };
                if prim.intersects_aabb(tile_box) {
                    bitset_set(bitset, words_per_row, row, col);
                }
            }
        }
    });

    coalesce_tile_bitset(
        bitset,
        rows,
        cols,
        words_per_row,
        tile_step,
        logical_w,
        logical_h,
    )
}

fn coalesce_tile_bitset(
    bitset: &[u64],
    rows: usize,
    cols: usize,
    words_per_row: usize,
    tile_step: i32,
    logical_w: i32,
    logical_h: i32,
) -> Vec<LogicalRect> {
    let mut completed: Vec<LogicalRect> = Vec::with_capacity(28);
    let mut active_spans: Vec<LogicalRect> = Vec::with_capacity(8);
    let mut row_spans: Vec<LogicalRect> = Vec::with_capacity(8);
    let mut next_active: Vec<LogicalRect> = Vec::with_capacity(8);

    for row in 0..rows {
        let ly0 = (row as i32) * tile_step;
        let ly1 = (ly0 + tile_step).min(logical_h);
        let row_h = ly1 - ly0;

        row_spans.clear();
        let mut run_start_x: Option<i32> = None;
        let mut run_end_x: i32 = 0;

        for col in 0..cols {
            let lx0 = (col as i32) * tile_step;
            let lx1 = (lx0 + tile_step).min(logical_w);
            if bitset_is_set(bitset, words_per_row, row, col) {
                if run_start_x.is_none() {
                    run_start_x = Some(lx0);
                }
                run_end_x = lx1;
            } else if let Some(start_x) = run_start_x.take() {
                row_spans.push(LogicalRect::new(start_x, ly0, run_end_x - start_x, row_h));
            }
        }
        if let Some(start_x) = run_start_x.take() {
            row_spans.push(LogicalRect::new(start_x, ly0, run_end_x - start_x, row_h));
        }

        // Vertically coalesce spans with identical (x, width) from the immediately preceding row.
        next_active.clear();
        let mut old_idx = 0;
        let mut new_idx = 0;
        while old_idx < active_spans.len() && new_idx < row_spans.len() {
            let old = active_spans[old_idx];
            let cur = row_spans[new_idx];
            if old.x == cur.x && old.width == cur.width && old.bottom() == cur.y {
                next_active.push(LogicalRect::new(
                    old.x,
                    old.y,
                    old.width,
                    old.height + cur.height,
                ));
                old_idx += 1;
                new_idx += 1;
            } else if old.x < cur.x || (old.x == cur.x && old.width < cur.width) {
                completed.push(old);
                old_idx += 1;
            } else {
                next_active.push(cur);
                new_idx += 1;
            }
        }
        while old_idx < active_spans.len() {
            completed.push(active_spans[old_idx]);
            old_idx += 1;
        }
        while new_idx < row_spans.len() {
            next_active.push(row_spans[new_idx]);
            new_idx += 1;
        }

        std::mem::swap(&mut active_spans, &mut next_active);
    }

    completed.extend(active_spans);
    completed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::renderer::{GuestPetScene, HitZone, InlineChatCompose, MainPetScene};
    use kurocat_core::{CompanionProp, GuestPetState, PawSide, PetExpression, PetState};

    #[test]
    fn coalesces_contiguous_horizontal_and_vertical_bitset_tiles_into_single_rect() {
        // 4x4 grid of 8x8 tiles (32x32 logical) with central 2x2 block [1..3, 1..3) occupied
        let mut bitset = [0_u64; 4];
        for r in 1..3 {
            for c in 1..3 {
                bitset_set(&mut bitset, 1, r, c);
            }
        }
        let rects = coalesce_tile_bitset(&bitset, 4, 4, 1, 8, 32, 32);
        assert_eq!(rects, vec![LogicalRect::new(8, 8, 16, 16)]);
    }

    #[test]
    fn analytic_hit_mask_handles_zero_or_negative_bounds_cleanly() {
        let scene = RenderScene::main(PetState::new("black"));
        assert!(compute_analytic_hit_mask(&scene, 0, 330).is_empty());
        assert!(compute_analytic_hit_mask(&scene, 315, 0).is_empty());
        assert!(compute_analytic_hit_mask(&scene, -10, 330).is_empty());
    }

    #[test]
    fn analytic_hit_mask_covers_all_hit_zones_and_excludes_empty_corners_without_pixels() {
        let mut pet = PetState::new("tuxedo");
        pet.on_key_down("KeyF", Some(PawSide::Left));
        pet.set_expression(PetExpression::Sleepy);
        let scene = RenderScene::Main(MainPetScene::new(pet).with_name_tag("小黑"));

        let rects = compute_analytic_hit_mask(&scene, 315, 330);
        assert!(!rects.is_empty(), "expected non-empty analytic hit-mask");
        assert!(
            rects.len() < 36,
            "expected compact coalesced hit-mask (< 36 rects), got {}",
            rects.len()
        );

        // Pairwise disjoint and within [0, 315) x [0, 330)
        for (i, r) in rects.iter().enumerate() {
            assert!(!r.is_empty());
            assert!(r.x >= 0 && r.y >= 0 && r.right() <= 315 && r.bottom() <= 330);
            for other in &rects[i + 1..] {
                assert!(!r.intersects(other), "overlap: {r:?} vs {other:?}");
            }
        }

        let mask_contains = |x: i32, y: i32| rects.iter().any(|r| r.contains(x, y));

        // Empty corners and open background regions must remain click-through
        for (empty_x, empty_y) in [
            (0, 0),
            (314, 0),
            (0, 329),
            (314, 329),
            (24, 24),
            (290, 24),
            (12, 120),
            (12, 318),
            (302, 318),
        ] {
            assert!(
                !mask_contains(empty_x, empty_y),
                "expected empty background ({empty_x}, {empty_y}) to be click-through"
            );
        }

        // All interactive HitZones (nose, chin, forehead head, collar fish name tag, lower belly body, tail, keyboard, mouse pad) must be covered
        for (hx, hy, expected_zone) in [
            (164, 116, HitZone::Nose),
            (164, 132, HitZone::Chin),
            (164, 92, HitZone::Head),
            (164, 152, HitZone::NameTag),
            (164, 188, HitZone::Body),
            (255, 150, HitZone::Tail),
            (164, 252, HitZone::Keyboard),
            (50, 250, HitZone::Keyboard),
        ] {
            assert_eq!(
                scene.hit_test(hx as f32, hy as f32, 315.0, 330.0),
                expected_zone,
                "unexpected zone at ({hx}, {hy})"
            );
            assert!(
                mask_contains(hx, hy),
                "expected interactive point ({hx}, {hy}) ({expected_zone:?}) to be inside analytic hit-mask"
            );
        }

        // Detached bottom pill area below keyboard (164, 296) must now be empty click-through!
        assert_eq!(scene.hit_test(164.0, 296.0, 315.0, 330.0), HitZone::None);
        assert!(
            !mask_contains(164, 296),
            "expected area below keyboard (164, 296) to be click-through when inline chat is closed"
        );
    }

    #[test]
    fn analytic_hit_mask_tracks_dynamic_overlays_typing_badge_bubble_and_inline_chat() {
        // 1. Speech bubble expands top region when active and disappears when cleared
        let plain_pet = PetState::new("ragdoll");
        let plain_mask = compute_analytic_hit_mask(&RenderScene::main(plain_pet.clone()), 315, 330);
        let has_top_bubble_plain = plain_mask.iter().any(|r| r.contains(164, 36));
        assert!(!has_top_bubble_plain);

        let mut bubble_pet = plain_pet.clone();
        bubble_pet.show_default_bubble("喵呜！今天写 Rust 真开心～");
        let bubble_mask = compute_analytic_hit_mask(&RenderScene::main(bubble_pet), 315, 330);
        assert!(
            bubble_mask.iter().any(|r| r.contains(164, 42)),
            "active speech bubble above cat crown must be included in analytic hit-mask"
        );

        // 2. Inline chat bar covers left/right composer bar ends (x=35, y=296) and (x=280, y=296)
        let chat_scene = RenderScene::Main(
            MainPetScene::new(plain_pet).with_inline_chat(InlineChatCompose::new("hello", 5)),
        );
        let chat_mask = compute_analytic_hit_mask(&chat_scene, 315, 330);
        assert!(chat_mask.iter().any(|r| r.contains(35, 296)));
        assert!(chat_mask.iter().any(|r| r.contains(280, 296)));

        // 3. Guest Pure mode + Typing Feedback badge includes badge at (248, 260) only while active
        let mut guest_on = GuestPetState::new("KC-7K9M3P2", "糯米", "calico", true);
        guest_on.set_prop(CompanionProp::Pure);
        let mut guest_off = guest_on.clone();
        guest_off.set_show_guest_typing(false);

        let idle_guest_mask = compute_analytic_hit_mask(
            &RenderScene::Guest(GuestPetScene::new(guest_on.clone())),
            315,
            330,
        );
        assert!(!idle_guest_mask.iter().any(|r| r.contains(248, 260)));

        guest_on.on_remote_key_pulse();
        guest_off.on_remote_key_pulse();
        let typing_guest_mask = compute_analytic_hit_mask(
            &RenderScene::Guest(GuestPetScene::new(guest_on.clone())),
            315,
            330,
        );
        assert!(typing_guest_mask.iter().any(|r| r.contains(248, 260)));

        guest_on.tick(1.2);
        guest_off.tick(1.2);
        let expired_on_mask =
            compute_analytic_hit_mask(&RenderScene::Guest(GuestPetScene::new(guest_on)), 315, 330);
        let expired_off_mask =
            compute_analytic_hit_mask(&RenderScene::Guest(GuestPetScene::new(guest_off)), 315, 330);
        assert!(!expired_on_mask.iter().any(|r| r.contains(248, 260)));
        assert_eq!(expired_on_mask, expired_off_mask);
    }
}
