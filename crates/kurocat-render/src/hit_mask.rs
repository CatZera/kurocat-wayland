//! Pixel-alpha hit-mask decomposition into compact non-overlapping `Vec<LogicalRect>` spans.
//!
//! Samples the rendered 8-bit alpha channel (`alpha >= threshold`) on a coarse logical tile grid
//! (default 8×8 logical px), merges contiguous occupied tiles horizontally into row spans, and
//! coalesces matching horizontal spans vertically across adjacent rows so `wl_surface.set_input_region`
//! stays compact (typically 12–30 rectangles) while keeping transparent corners click-through.

use crate::renderer::LogicalRect;

/// Default minimum 8-bit alpha (`0..=255`) required for a pixel to count as interactive.
pub const DEFAULT_HIT_ALPHA_THRESHOLD: u8 = 24;

/// Default logical tile granularity (in logical pixels) for compact hit-mask decomposition.
pub const DEFAULT_HIT_TILE_LOGICAL_PX: i32 = 8;

/// Decompose the alpha channel of a 4-bytes-per-pixel RGBA8 or BGRA8 physical buffer
/// into compact, pairwise-disjoint `LogicalRect`s strictly inside `(0, 0, logical_w, logical_h)`
/// using `DEFAULT_HIT_ALPHA_THRESHOLD` and `DEFAULT_HIT_TILE_LOGICAL_PX`.
pub fn compute_default_hit_mask(
    rgba_or_bgra_pixels: &[u8],
    physical_w: u32,
    physical_h: u32,
    logical_w: i32,
    logical_h: i32,
) -> Vec<LogicalRect> {
    decompose_alpha_hit_mask(
        rgba_or_bgra_pixels,
        physical_w,
        physical_h,
        logical_w,
        logical_h,
        DEFAULT_HIT_ALPHA_THRESHOLD,
        DEFAULT_HIT_TILE_LOGICAL_PX,
    )
}

/// Decompose the alpha channel (byte `+3` of each 4-byte pixel) of a physical surface buffer
/// into compact, non-overlapping `LogicalRect`s strictly inside `[0, logical_w) x [0, logical_h)`.
///
/// - Any pixel with `alpha >= max(1, alpha_threshold)` marks its enclosing logical tile occupied.
/// - Adjacent occupied tiles in the same row are merged into a single horizontal span.
/// - Horizontal spans in consecutive rows with identical `(x, width)` are coalesced vertically.
/// - Transparent regions (such as `alpha == 0` corners) are never included.
pub fn decompose_alpha_hit_mask(
    rgba_or_bgra_pixels: &[u8],
    physical_w: u32,
    physical_h: u32,
    logical_w: i32,
    logical_h: i32,
    alpha_threshold: u8,
    tile_size_logical: i32,
) -> Vec<LogicalRect> {
    if physical_w == 0 || physical_h == 0 || logical_w <= 0 || logical_h <= 0 {
        return Vec::new();
    }

    let required_bytes = (physical_w as usize)
        .saturating_mul(physical_h as usize)
        .saturating_mul(4);
    if rgba_or_bgra_pixels.len() < required_bytes {
        return Vec::new();
    }

    // Never allow threshold 0 to classify alpha == 0 transparent background as occupied.
    let threshold = alpha_threshold.max(1);
    let tile_step = tile_size_logical.clamp(1, 64);

    let cols = ((logical_w + tile_step - 1) / tile_step) as usize;
    let rows = ((logical_h + tile_step - 1) / tile_step) as usize;

    // Precompute physical X intervals [px0, px1) for each logical tile column once.
    let mut col_bounds = Vec::with_capacity(cols);
    for col in 0..cols {
        let lx0 = (col as i32) * tile_step;
        let lx1 = (lx0 + tile_step).min(logical_w);
        let (px0, px1) = logical_span_to_physical(lx0, lx1, logical_w, physical_w);
        col_bounds.push((lx0, lx1, px0, px1));
    }

    let stride_bytes = (physical_w as usize) * 4;
    let mut completed: Vec<LogicalRect> = Vec::with_capacity(32);
    let mut active_spans: Vec<LogicalRect> = Vec::with_capacity(8);
    let mut row_spans: Vec<LogicalRect> = Vec::with_capacity(8);
    let mut next_active: Vec<LogicalRect> = Vec::with_capacity(8);

    for row in 0..rows {
        let ly0 = (row as i32) * tile_step;
        let ly1 = (ly0 + tile_step).min(logical_h);
        let row_h = ly1 - ly0;
        let (py0, py1) = logical_span_to_physical(ly0, ly1, logical_h, physical_h);

        row_spans.clear();
        let mut run_start_x: Option<i32> = None;
        let mut run_end_x: i32 = 0;

        for &(lx0, lx1, px0, px1) in &col_bounds {
            let occupied = tile_has_opaque_pixel(
                rgba_or_bgra_pixels,
                stride_bytes,
                px0,
                px1,
                py0,
                py1,
                threshold,
            );
            if occupied {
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

/// Map a half-open logical interval `[l0, l1)` in `[0, logical_len]` to a conservative
/// non-empty physical pixel interval `[p0, p1)` in `[0, physical_len]`.
#[inline]
fn logical_span_to_physical(l0: i32, l1: i32, logical_len: i32, physical_len: u32) -> (u32, u32) {
    let l_total = f64::from(logical_len.max(1));
    let p_total = f64::from(physical_len);

    let p0 = ((f64::from(l0.max(0)) * p_total) / l_total)
        .floor()
        .clamp(0.0, (physical_len.saturating_sub(1)) as f64) as u32;
    let p1 = ((f64::from(l1.max(l0 + 1)) * p_total) / l_total)
        .ceil()
        .clamp(f64::from(p0 + 1), p_total) as u32;
    (p0, p1)
}

/// Short-circuiting check returning `true` as soon as any physical pixel in `[px0, px1) x [py0, py1)`
/// has `alpha >= threshold`.
#[inline]
fn tile_has_opaque_pixel(
    pixels: &[u8],
    stride_bytes: usize,
    px0: u32,
    px1: u32,
    py0: u32,
    py1: u32,
    threshold: u8,
) -> bool {
    let x_start = px0 as usize;
    let x_end = px1 as usize;
    for py in (py0 as usize)..(py1 as usize) {
        let row_base = py * stride_bytes;
        for px in x_start..x_end {
            if pixels[row_base + px * 4 + 3] >= threshold {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesces_contiguous_horizontal_and_vertical_tiles_into_single_rect() {
        // 32x32 buffer at 1.0x with 8x8 logical tiles -> central 16x16 opaque square [8..24, 8..24)
        let (w, h) = (32_u32, 32_u32);
        let mut buf = vec![0_u8; (w * h * 4) as usize];
        for y in 8..24 {
            for x in 8..24 {
                let idx = ((y * w + x) * 4) as usize;
                buf[idx + 3] = 200;
            }
        }

        let rects = decompose_alpha_hit_mask(&buf, w, h, 32, 32, 24, 8);
        assert_eq!(rects, vec![LogicalRect::new(8, 8, 16, 16)]);
    }

    #[test]
    fn threshold_zero_still_excludes_transparent_alpha_zero_pixels() {
        let (w, h) = (24_u32, 24_u32);
        let mut buf = vec![0_u8; (w * h * 4) as usize];
        // Single alpha=1 pixel in center tile (8..16, 8..16)
        buf[((10 * w + 10) * 4 + 3) as usize] = 1;

        let rects = decompose_alpha_hit_mask(&buf, w, h, 24, 24, 0, 8);
        assert_eq!(rects, vec![LogicalRect::new(8, 8, 8, 8)]);
    }
}
