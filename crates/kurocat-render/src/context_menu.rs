//! Deterministic layout, hit-testing, and obsidian-lime `tiny-skia` + `cosmic-text`
//! rasterizer for the single-surface Wayland `xdg_popup` **Pet Context Menu** (ADR 0011).

use kurocat_core::{ContextMenuEntry, ContextMenuItem, ContextMenuRowTone, ContextMenuState, Rgba};
use tiny_skia::{
    Color, FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, PixmapMut, Stroke,
    Transform,
};

use crate::renderer::{logical_size_from_physical, sanitize_scale, LogicalRect, RenderSurface};
use crate::text::{PhysicalClipRect, TextDrawParams, TextEngine};

/// Logical width of the **Pet Context Menu** popup card (`1.0x` scale).
pub const CONTEXT_MENU_WIDTH_LOGICAL: u32 = 272;

/// Top/bottom inner vertical padding of the popup card in logical pixels.
pub const CONTEXT_MENU_PAD_Y_LOGICAL: i32 = 6;

/// Left/right inner horizontal padding around hover pills in logical pixels.
pub const CONTEXT_MENU_PAD_X_LOGICAL: i32 = 5;

/// Logical height of a top-level selectable row.
pub const CONTEXT_MENU_ITEM_HEIGHT_LOGICAL: i32 = 28;

/// Logical height of an indented inline accordion sub-row.
pub const CONTEXT_MENU_SUBITEM_HEIGHT_LOGICAL: i32 = 25;

/// Logical height of a horizontal divider band.
pub const CONTEXT_MENU_SEPARATOR_HEIGHT_LOGICAL: i32 = 9;

/// Corner radius of the outer obsidian popup card in logical pixels.
pub const CONTEXT_MENU_CORNER_RADIUS_LOGICAL: f32 = 10.0;

// Obsidian-lime theme palette (`#18181b` card, `#27272a` border, `#d4f044` lime accent, `#f4f4f5` text)
const COLOR_CARD_BG: Rgba = [0x18, 0x18, 0x1B, 0xFA];
const COLOR_CARD_BORDER: Rgba = [0x27, 0x27, 0x2A, 0xFF];
const COLOR_SUBSECTION_WELL: Rgba = [0x11, 0x11, 0x14, 0xD8];
const COLOR_LIME_ACCENT: Rgba = [0xD4, 0xF0, 0x44, 0xFF];
const COLOR_HOVER_FILL: Rgba = [0xD4, 0xF0, 0x44, 0x29];
const COLOR_HOVER_BORDER: Rgba = [0xD4, 0xF0, 0x44, 0x72];
const COLOR_DANGER_HOVER_FILL: Rgba = [0xEF, 0x44, 0x44, 0x2E];
const COLOR_DANGER_HOVER_BORDER: Rgba = [0xF8, 0x71, 0x71, 0x78];
const COLOR_TEXT_PRIMARY: Rgba = [0xF4, 0xF4, 0xF5, 0xFF];
const COLOR_TEXT_MUTED: Rgba = [0xA1, 0xA1, 0xAA, 0xFF];
const COLOR_TEXT_DANGER: Rgba = [0xFC, 0xA5, 0xA5, 0xFF];
const COLOR_BADGE_BG: Rgba = [0x27, 0x27, 0x2A, 0xFF];

/// Logical geometry of a single entry (`Item` or `Separator`) inside [`ContextMenuLayout`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextMenuRowLayout {
    pub entry_index: usize,
    pub rect: LogicalRect,
    pub is_selectable: bool,
    pub is_indented: bool,
}

/// Complete deterministic logical layout of a [`ContextMenuState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextMenuLayout {
    pub logical_width: u32,
    pub logical_height: u32,
    pub rows: Vec<ContextMenuRowLayout>,
}

impl ContextMenuLayout {
    /// Logical `(width, height)` suitable for `XdgPositioner::set_size` and `xdg_surface.set_window_geometry`.
    #[inline]
    pub const fn logical_size(&self) -> (u32, u32) {
        (self.logical_width, self.logical_height)
    }

    /// Look up the logical bounding rectangle of `entry_index`.
    pub fn row_rect(&self, entry_index: usize) -> Option<LogicalRect> {
        self.rows
            .iter()
            .find(|r| r.entry_index == entry_index)
            .map(|r| r.rect)
    }

    /// Hit-test a popup-local logical coordinate `(logical_x, logical_y)` against selectable `Item` rows.
    ///
    /// Returns `None` for out-of-bounds coordinates, `NaN`, outer card padding, or `Separator` rows.
    pub fn hit_test_entry(&self, logical_x: f32, logical_y: f32) -> Option<usize> {
        if !logical_x.is_finite() || !logical_y.is_finite() {
            return None;
        }
        let max_w = self.logical_width as f32;
        let max_h = self.logical_height as f32;
        if logical_x < 2.0 || logical_x >= (max_w - 2.0) || logical_y < 0.0 || logical_y >= max_h {
            return None;
        }

        self.rows
            .iter()
            .find(|row| {
                row.is_selectable
                    && logical_x >= row.rect.x as f32
                    && logical_x < row.rect.right() as f32
                    && logical_y >= row.rect.y as f32
                    && logical_y < row.rect.bottom() as f32
            })
            .map(|row| row.entry_index)
    }
}

/// Compute the deterministic logical layout for `menu`.
pub fn layout_context_menu(menu: &ContextMenuState) -> ContextMenuLayout {
    let width = CONTEXT_MENU_WIDTH_LOGICAL;
    let inner_x = CONTEXT_MENU_PAD_X_LOGICAL;
    let inner_w = (width as i32 - CONTEXT_MENU_PAD_X_LOGICAL * 2).max(16);

    let mut y = CONTEXT_MENU_PAD_Y_LOGICAL;
    let mut rows = Vec::with_capacity(menu.entries().len());

    for (idx, entry) in menu.entries().iter().enumerate() {
        match entry {
            ContextMenuEntry::Item(item) => {
                let h = if item.indented {
                    CONTEXT_MENU_SUBITEM_HEIGHT_LOGICAL
                } else {
                    CONTEXT_MENU_ITEM_HEIGHT_LOGICAL
                };
                rows.push(ContextMenuRowLayout {
                    entry_index: idx,
                    rect: LogicalRect::new(inner_x, y, inner_w, h),
                    is_selectable: true,
                    is_indented: item.indented,
                });
                y += h;
            }
            ContextMenuEntry::Separator => {
                let h = CONTEXT_MENU_SEPARATOR_HEIGHT_LOGICAL;
                rows.push(ContextMenuRowLayout {
                    entry_index: idx,
                    rect: LogicalRect::new(0, y, width as i32, h),
                    is_selectable: false,
                    is_indented: false,
                });
                y += h;
            }
        }
    }

    y += CONTEXT_MENU_PAD_Y_LOGICAL;
    ContextMenuLayout {
        logical_width: width,
        logical_height: y.max(24) as u32,
        rows,
    }
}

/// Rasterize `menu` onto a newly allocated premultiplied RGBA8 [`RenderSurface`] at
/// `(physical_w, physical_h)` physical pixels and Wayland fractional `scale`.
pub fn render_context_menu(
    text_engine: &mut TextEngine,
    menu: &ContextMenuState,
    physical_w: u32,
    physical_h: u32,
    scale: f32,
) -> RenderSurface {
    if physical_w == 0 || physical_h == 0 {
        return RenderSurface::new(0, 0);
    }
    let clean_scale = sanitize_scale(scale);
    let (logical_w, logical_h) = logical_size_from_physical(physical_w, physical_h, clean_scale);
    let Some(mut pixmap) = Pixmap::new(physical_w, physical_h) else {
        return RenderSurface::new(0, 0);
    };
    draw_context_menu_into(
        &mut pixmap,
        text_engine,
        menu,
        logical_w as f32,
        logical_h as f32,
    );
    RenderSurface::from_premultiplied_rgba8(physical_w, physical_h, pixmap.take())
}

/// Rasterize `menu` directly into a caller-owned `Pixmap` (cleared to transparent first).
pub(crate) fn draw_context_menu_into(
    pixmap: &mut Pixmap,
    text_engine: &mut TextEngine,
    menu: &ContextMenuState,
    logical_w: f32,
    logical_h: f32,
) {
    pixmap.fill(Color::TRANSPARENT);
    let surf_w = pixmap.width();
    let surf_h = pixmap.height();
    if surf_w == 0 || surf_h == 0 {
        return;
    }

    let layout = layout_context_menu(menu);
    let base_w = (layout.logical_width as f32).max(1.0);
    let base_h = (layout.logical_height as f32).max(1.0);
    let target_lw = if logical_w > 1.0 { logical_w } else { base_w };
    let target_lh = if logical_h > 1.0 { logical_h } else { base_h };

    let sx = (surf_w as f32) / base_w;
    let sy = (surf_h as f32) / base_h;
    let _ = (target_lw, target_lh);
    let px_scale = (sx + sy) * 0.5;
    let xform = Transform::from_row(sx, 0.0, 0.0, sy, 0.0, 0.0);

    // 1. Outer obsidian rounded card (`#18181b`) + subtle `#27272a` 1px border
    let radius = CONTEXT_MENU_CORNER_RADIUS_LOGICAL
        .min(base_w * 0.25)
        .min(base_h * 0.25);
    if let Some(card_path) = build_rounded_rect_path(0.5, 0.5, base_w - 1.0, base_h - 1.0, radius) {
        pixmap.fill_path(
            &card_path,
            &solid_paint(COLOR_CARD_BG),
            FillRule::Winding,
            xform,
            None,
        );
        let border_stroke = Stroke {
            width: 1.0,
            ..Stroke::default()
        };
        pixmap.stroke_path(
            &card_path,
            &solid_paint(COLOR_CARD_BORDER),
            &border_stroke,
            xform,
            None,
        );
    }

    // 2. Subtle recessed well behind contiguous indented accordion sub-rows
    draw_indented_section_wells(pixmap, &layout, xform);

    // 3. Rows: hover/focus highlights, dividers, checkmarks, swatches, labels, badges, chevrons
    let highlighted = menu.highlighted_entry();
    for row in &layout.rows {
        let Some(entry) = menu.entries().get(row.entry_index) else {
            continue;
        };
        match entry {
            ContextMenuEntry::Separator => {
                draw_separator_row(pixmap, row.rect, xform);
            }
            ContextMenuEntry::Item(item) => {
                let is_highlighted = highlighted == Some(row.entry_index);
                draw_item_row(
                    pixmap,
                    text_engine,
                    item,
                    row.rect,
                    is_highlighted,
                    xform,
                    sx,
                    sy,
                    px_scale,
                );
            }
        }
    }
}

fn draw_indented_section_wells(pixmap: &mut Pixmap, layout: &ContextMenuLayout, xform: Transform) {
    let mut idx = 0;
    while idx < layout.rows.len() {
        if layout.rows[idx].is_indented {
            let first = layout.rows[idx].rect;
            let mut end = idx;
            while end + 1 < layout.rows.len() && layout.rows[end + 1].is_indented {
                end += 1;
            }
            let last = layout.rows[end].rect;
            let wx = (first.x as f32) + 3.0;
            let wy = (first.y as f32) + 1.0;
            let ww = (first.width as f32 - 6.0).max(8.0);
            let wh = ((last.bottom() - first.y) as f32 - 2.0).max(8.0);
            if let Some(well_path) = build_rounded_rect_path(wx, wy, ww, wh, 6.0) {
                pixmap.fill_path(
                    &well_path,
                    &solid_paint(COLOR_SUBSECTION_WELL),
                    FillRule::Winding,
                    xform,
                    None,
                );
            }
            idx = end + 1;
        } else {
            idx += 1;
        }
    }
}

fn draw_separator_row(pixmap: &mut Pixmap, rect: LogicalRect, xform: Transform) {
    let y = rect.y as f32 + (rect.height as f32) * 0.5;
    let x0 = 11.0;
    let x1 = (rect.width as f32 - 11.0).max(x0 + 4.0);
    let mut pb = PathBuilder::new();
    pb.move_to(x0, y);
    pb.line_to(x1, y);
    if let Some(path) = pb.finish() {
        let stroke = Stroke {
            width: 1.0,
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &solid_paint(COLOR_CARD_BORDER), &stroke, xform, None);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_item_row(
    pixmap: &mut Pixmap,
    text_engine: &mut TextEngine,
    item: &ContextMenuItem,
    rect: LogicalRect,
    is_highlighted: bool,
    xform: Transform,
    sx: f32,
    sy: f32,
    px_scale: f32,
) {
    let rx = if item.indented {
        rect.x as f32 + 5.0
    } else {
        rect.x as f32
    };
    let rw = if item.indented {
        (rect.width as f32 - 10.0).max(16.0)
    } else {
        rect.width as f32
    };
    let ry = rect.y as f32 + 1.0;
    let rh = (rect.height as f32 - 2.0).max(10.0);
    let mid_y = rect.y as f32 + (rect.height as f32) * 0.5;

    // 1. Hover / keyboard-focus pill + crisp left lime indicator bar
    if is_highlighted {
        let (fill_c, border_c, bar_c) = match item.tone {
            ContextMenuRowTone::Normal => (COLOR_HOVER_FILL, COLOR_HOVER_BORDER, COLOR_LIME_ACCENT),
            ContextMenuRowTone::Danger => (
                COLOR_DANGER_HOVER_FILL,
                COLOR_DANGER_HOVER_BORDER,
                COLOR_TEXT_DANGER,
            ),
        };
        if let Some(pill) = build_rounded_rect_path(rx, ry, rw, rh, 6.0) {
            pixmap.fill_path(&pill, &solid_paint(fill_c), FillRule::Winding, xform, None);
            let stroke = Stroke {
                width: 1.0,
                ..Stroke::default()
            };
            pixmap.stroke_path(&pill, &solid_paint(border_c), &stroke, xform, None);
        }
        if let Some(bar) = build_rounded_rect_path(rx + 2.5, mid_y - 6.5, 2.6, 13.0, 1.3) {
            pixmap.fill_path(&bar, &solid_paint(bar_c), FillRule::Winding, xform, None);
        }
    }

    let left_gutter_x = if item.indented { rx + 13.5 } else { rx + 14.5 };

    // 2. Active checkmark (`#d4f044` lime vector tick)
    if item.checked == Some(true) {
        draw_checkmark(pixmap, left_gutter_x, mid_y, COLOR_LIME_ACCENT, xform);
    }

    // 3. Optional breed color swatch dot
    let mut label_x = if item.indented { rx + 26.0 } else { rx + 27.0 };
    if let Some(swatch) = item.swatch_rgba {
        draw_swatch_dot(pixmap, label_x + 3.5, mid_y, swatch, xform);
        label_x += 12.5;
    }

    // 4. Right-side chevron (`▸` / `▾`) or status badge (`2D` / `3D`)
    let mut right_limit_x = rx + rw - 10.0;
    if let Some(expanded) = item.chevron_expanded {
        let chev_color = if expanded || is_highlighted {
            COLOR_LIME_ACCENT
        } else {
            COLOR_TEXT_MUTED
        };
        let chev_cx = rx + rw - 13.0;
        draw_chevron(pixmap, chev_cx, mid_y, expanded, chev_color, xform);
        right_limit_x = chev_cx - 8.0;
    } else if let Some(badge_text) = item.badge.as_deref().filter(|s| !s.is_empty()) {
        let badge_w = 26.0_f32;
        let badge_h = 16.0_f32;
        let bx = rx + rw - badge_w - 8.0;
        let by = mid_y - badge_h * 0.5;
        if let Some(bp) = build_rounded_rect_path(bx, by, badge_w, badge_h, 4.5) {
            pixmap.fill_path(
                &bp,
                &solid_paint(COLOR_BADGE_BG),
                FillRule::Winding,
                xform,
                None,
            );
            let stroke = Stroke {
                width: 0.9,
                ..Stroke::default()
            };
            pixmap.stroke_path(&bp, &solid_paint(COLOR_HOVER_BORDER), &stroke, xform, None);
        }
        let surf_w = pixmap.width();
        let surf_h = pixmap.height();
        let mut pm: PixmapMut<'_> = pixmap.as_mut();
        let badge_font = 10.0_f32;
        let badge_lh = 13.0_f32;
        let measured = text_engine.measure_single_line_width(badge_text, badge_font);
        let tx = bx + ((badge_w - measured) * 0.5).max(2.0);
        let ty = mid_y - badge_lh * 0.52;
        let clip = PhysicalClipRect::from_xywh(
            bx * sx,
            by * sy,
            badge_w * sx,
            badge_h * sy,
            surf_w,
            surf_h,
        );
        text_engine.draw_single_line_weighted(
            &mut pm,
            badge_text,
            (badge_font, badge_lh),
            true,
            TextDrawParams {
                origin_px: (tx * sx, ty * sy),
                px_scale,
                rgba: COLOR_LIME_ACCENT,
                clip,
            },
        );
        right_limit_x = bx - 6.0;
    }

    // 5. Primary CJK + Latin label
    let text_color = match item.tone {
        ContextMenuRowTone::Danger => COLOR_TEXT_DANGER,
        ContextMenuRowTone::Normal => {
            if item.checked == Some(true) || item.chevron_expanded == Some(true) {
                COLOR_LIME_ACCENT
            } else {
                COLOR_TEXT_PRIMARY
            }
        }
    };
    let font_size = if item.indented { 11.8_f32 } else { 12.5_f32 };
    let line_height = if item.indented { 15.5_f32 } else { 16.5_f32 };
    let semibold =
        is_highlighted || item.checked == Some(true) || item.chevron_expanded == Some(true);
    let label_max_w = (right_limit_x - label_x).max(16.0);
    let text_top_y = mid_y - line_height * 0.52;

    let surf_w = pixmap.width();
    let surf_h = pixmap.height();
    let clip = PhysicalClipRect::from_xywh(
        label_x * sx,
        ry * sy,
        label_max_w * sx,
        rh * sy,
        surf_w,
        surf_h,
    );
    let mut pm: PixmapMut<'_> = pixmap.as_mut();
    text_engine.draw_single_line_weighted(
        &mut pm,
        &item.label,
        (font_size, line_height),
        semibold,
        TextDrawParams {
            origin_px: (label_x * sx, text_top_y * sy),
            px_scale,
            rgba: text_color,
            clip,
        },
    );
}

fn draw_checkmark(pixmap: &mut Pixmap, cx: f32, cy: f32, rgba: Rgba, xform: Transform) {
    let mut pb = PathBuilder::new();
    pb.move_to(cx - 4.2, cy + 0.2);
    pb.line_to(cx - 1.2, cy + 3.3);
    pb.line_to(cx + 4.4, cy - 3.2);
    if let Some(path) = pb.finish() {
        let stroke = Stroke {
            width: 1.85,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &solid_paint(rgba), &stroke, xform, None);
    }
}

fn draw_chevron(
    pixmap: &mut Pixmap,
    cx: f32,
    cy: f32,
    expanded: bool,
    rgba: Rgba,
    xform: Transform,
) {
    let mut pb = PathBuilder::new();
    if expanded {
        // Downward chevron `▾`
        pb.move_to(cx - 3.6, cy - 1.6);
        pb.line_to(cx, cy + 2.2);
        pb.line_to(cx + 3.6, cy - 1.6);
    } else {
        // Rightward chevron `▸`
        pb.move_to(cx - 1.6, cy - 3.6);
        pb.line_to(cx + 2.2, cy);
        pb.line_to(cx - 1.6, cy + 3.6);
    }
    if let Some(path) = pb.finish() {
        let stroke = Stroke {
            width: 1.65,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &solid_paint(rgba), &stroke, xform, None);
    }
}

fn draw_swatch_dot(pixmap: &mut Pixmap, cx: f32, cy: f32, rgba: Rgba, xform: Transform) {
    if let Some(dot) = build_rounded_rect_path(cx - 3.6, cy - 3.6, 7.2, 7.2, 3.6) {
        pixmap.fill_path(&dot, &solid_paint(rgba), FillRule::Winding, xform, None);
        let stroke = Stroke {
            width: 0.9,
            ..Stroke::default()
        };
        pixmap.stroke_path(
            &dot,
            &solid_paint([0xFF, 0xFF, 0xFF, 0x44]),
            &stroke,
            xform,
            None,
        );
    }
}

fn solid_paint(rgba: Rgba) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]);
    paint.anti_alias = true;
    paint
}

fn build_rounded_rect_path(x: f32, y: f32, w: f32, h: f32, radius: f32) -> Option<Path> {
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let r = radius.clamp(0.0, (w * 0.5).min(h * 0.5));
    if r <= 0.05 {
        let mut pb = PathBuilder::new();
        pb.move_to(x, y);
        pb.line_to(x + w, y);
        pb.line_to(x + w, y + h);
        pb.line_to(x, y + h);
        pb.close();
        return pb.finish();
    }

    // Quarter-circle cubic Bezier constant `4 * (sqrt(2) - 1) / 3`
    const KAPPA: f32 = 0.552_284_8;
    let c = r * KAPPA;
    let right = x + w;
    let bottom = y + h;

    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(right - r, y);
    pb.cubic_to(right - r + c, y, right, y + r - c, right, y + r);
    pb.line_to(right, bottom - r);
    pb.cubic_to(
        right,
        bottom - r + c,
        right - r + c,
        bottom,
        right - r,
        bottom,
    );
    pb.line_to(x + r, bottom);
    pb.cubic_to(x + r - c, bottom, x, bottom - r + c, x, bottom - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - c, x + r - c, y, x + r, y);
    pb.close();
    pb.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurocat_core::{
        CompanionProp, ContextMenuKey, ContextMenuKeyOutcome, ContextMenuSection,
        ContextMenuTarget, DaemonSnapshot, GuestDockMode, PetExpression, RenderMode,
        VisitSessionPhase,
    };

    fn assert_valid_rounded_menu_surface(surface: &RenderSurface) {
        assert!(surface.width >= 64 && surface.height >= 64);
        let (w, h) = (surface.width, surface.height);

        // Rounded card exterior corners must be 100% transparent
        for (cx, cy) in [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] {
            assert_eq!(
                surface.alpha_at(cx, cy),
                0,
                "expected transparent corner ({cx}, {cy}), got {:?}",
                surface.pixel_at(cx, cy)
            );
        }

        // Premultiplied RGBA8 invariant + substantial obsidian interior pixels
        let mut opaque_px = 0_usize;
        for &[r, g, b, a] in surface.as_bytes().as_chunks::<4>().0 {
            assert!(
                r <= a && g <= a && b <= a,
                "premultiplied invariant violated: [{r}, {g}, {b}, {a}]"
            );
            if a >= 200 {
                opaque_px += 1;
            }
        }
        assert!(
            opaque_px > ((w as usize * h as usize) * 3 / 4),
            "expected solid rounded card fill, got {opaque_px} opaque pixels"
        );
    }

    #[test]
    fn layout_and_hit_test_cover_main_and_guest_inline_accordion_height_recalculation() {
        let mut snap = DaemonSnapshot::default();
        snap.settings.cat_breed = "calico".to_string();
        snap.active_expression = PetExpression::Wink;

        // 1. Main menu collapsed -> Breed expanded -> Expression expanded -> collapsed
        let mut main_menu = ContextMenuState::new(ContextMenuTarget::Main, &snap);
        let base_layout = layout_context_menu(&main_menu);
        assert_eq!(base_layout.logical_width, CONTEXT_MENU_WIDTH_LOGICAL);
        let base_h = base_layout.logical_height;

        // Out-of-bounds, padding, NaN, and separator rows never hit an item
        assert_eq!(base_layout.hit_test_entry(-1.0, 20.0), None);
        assert_eq!(base_layout.hit_test_entry(f32::NAN, 20.0), None);
        assert_eq!(base_layout.hit_test_entry(120.0, 1.0), None);
        let sep_rect = base_layout.row_rect(3).expect("first separator rect");
        assert_eq!(
            base_layout.hit_test_entry(120.0, sep_rect.y as f32 + 4.0),
            None
        );

        // Every selectable row hits its exact entry_index at its center
        for row in &base_layout.rows {
            let cy = row.rect.y as f32 + (row.rect.height as f32) * 0.5;
            let hit = base_layout.hit_test_entry(120.0, cy);
            if row.is_selectable {
                assert_eq!(hit, Some(row.entry_index));
            } else {
                assert_eq!(hit, None);
            }
        }

        // Expand Breed (8 sub-items * 25px = +200px height)
        main_menu.toggle_section(ContextMenuSection::Breed, &snap);
        let breed_layout = layout_context_menu(&main_menu);
        assert_eq!(
            breed_layout.logical_height,
            base_h + (8 * CONTEXT_MENU_SUBITEM_HEIGHT_LOGICAL as u32)
        );
        for row in &breed_layout.rows {
            if row.is_selectable {
                let cy = row.rect.y as f32 + (row.rect.height as f32) * 0.5;
                assert_eq!(
                    breed_layout.hit_test_entry(120.0, cy),
                    Some(row.entry_index)
                );
            }
        }

        // Expand Expression (collapses Breed; 8 expressions * 25px = same +200px height)
        main_menu.toggle_section(ContextMenuSection::Expression, &snap);
        let expr_layout = layout_context_menu(&main_menu);
        assert_eq!(expr_layout.logical_height, breed_layout.logical_height);

        // Collapse Expression -> returns to exact collapsed height
        main_menu.toggle_section(ContextMenuSection::Expression, &snap);
        assert_eq!(layout_context_menu(&main_menu).logical_height, base_h);

        // 2. Guest menu collapsed -> CompanionProp (+6 * 25px) -> DockMode (+7 * 25px)
        let mut guest_menu = ContextMenuState::new(ContextMenuTarget::Guest, &snap);
        let guest_base = layout_context_menu(&guest_menu);

        guest_menu.toggle_section(ContextMenuSection::CompanionProp, &snap);
        let guest_prop_layout = layout_context_menu(&guest_menu);
        assert_eq!(
            guest_prop_layout.logical_height,
            guest_base.logical_height + (6 * CONTEXT_MENU_SUBITEM_HEIGHT_LOGICAL as u32)
        );

        guest_menu.toggle_section(ContextMenuSection::DockMode, &snap);
        let guest_dock_layout = layout_context_menu(&guest_menu);
        assert_eq!(
            guest_dock_layout.logical_height,
            guest_base.logical_height + (7 * CONTEXT_MENU_SUBITEM_HEIGHT_LOGICAL as u32)
        );
    }

    #[test]
    fn rasterizes_main_and_guest_cjk_menus_with_hover_focus_and_headless_empty_fonts() {
        let mut snap = DaemonSnapshot::default();
        snap.settings.cat_breed = "ragdoll".to_string();
        snap.active_expression = PetExpression::Love;
        snap.active_render_mode = RenderMode::ThreeD;
        snap.paused = true;
        snap.settings.sound_muted = true;
        snap.visit.phase = VisitSessionPhase::Visiting;
        snap.visit.guest_prop = CompanionProp::Cafe;
        snap.visit.dock_mode = GuestDockMode::StackHostTop;

        let mut sys_text = TextEngine::new();
        let mut headless_text = TextEngine::new_headless_empty();

        // Main menu expanded + hovered/focused across 1.0x, 2.0x, and Niri 2.6667x scales
        let mut main_menu = ContextMenuState::new(ContextMenuTarget::Main, &snap);
        main_menu.toggle_section(ContextMenuSection::Breed, &snap);
        let layout = layout_context_menu(&main_menu);

        let unhovered = render_context_menu(
            &mut sys_text,
            &main_menu,
            layout.logical_width,
            layout.logical_height,
            1.0,
        );
        assert_valid_rounded_menu_surface(&unhovered);

        assert!(main_menu.set_hovered_entry(Some(0)));
        let hovered = render_context_menu(
            &mut sys_text,
            &main_menu,
            layout.logical_width,
            layout.logical_height,
            1.0,
        );
        assert_valid_rounded_menu_surface(&hovered);
        assert_ne!(
            unhovered.pixels, hovered.pixels,
            "lime hover highlight must visibly alter row pixels"
        );

        assert_eq!(
            main_menu.handle_key(ContextMenuKey::Down, &snap),
            ContextMenuKeyOutcome::FocusMoved
        );
        for scale in [1.5_f32, 2.0, 2.6667] {
            let pw = ((layout.logical_width as f32) * scale).round() as u32;
            let ph = ((layout.logical_height as f32) * scale).round() as u32;
            let hi_dpi = render_context_menu(&mut sys_text, &main_menu, pw, ph, scale);
            assert_valid_rounded_menu_surface(&hi_dpi);

            let headless = render_context_menu(&mut headless_text, &main_menu, pw, ph, scale);
            assert_valid_rounded_menu_surface(&headless);
        }

        // If system fonts are installed on host, verify shaped CJK glyphs alter pixels vs zero-font headless
        if sys_text.has_fonts() {
            let with_fonts = render_context_menu(
                &mut sys_text,
                &main_menu,
                layout.logical_width,
                layout.logical_height,
                1.0,
            );
            let without_fonts = render_context_menu(
                &mut headless_text,
                &main_menu,
                layout.logical_width,
                layout.logical_height,
                1.0,
            );
            assert_ne!(
                with_fonts.pixels, without_fonts.pixels,
                "expected cosmic-text CJK+Latin glyphs to rasterize onto menu rows"
            );
        }

        // Guest menu with DockMode expanded + danger row focused
        let mut guest_menu = ContextMenuState::new(ContextMenuTarget::Guest, &snap);
        guest_menu.toggle_section(ContextMenuSection::DockMode, &snap);
        let _ = guest_menu.handle_key(ContextMenuKey::Up, &snap);
        let gl = layout_context_menu(&guest_menu);
        let guest_surf = render_context_menu(
            &mut sys_text,
            &guest_menu,
            gl.logical_width * 2,
            gl.logical_height * 2,
            2.0,
        );
        assert_valid_rounded_menu_surface(&guest_surf);

        // Zero-size safety
        let empty = render_context_menu(&mut sys_text, &guest_menu, 0, 0, 1.0);
        assert!(empty.as_bytes().is_empty());
    }
}
