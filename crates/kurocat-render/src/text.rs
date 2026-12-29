//! CJK and Unicode text shaping & rasterization via `cosmic-text` + `fontdb`.
//!
//! Shapes speech/chat bubbles, pet name tags, and the inline-chat composer bar
//! (`zwp_text_input_v3` committed text + underlined IME preedit + insertion cursor)
//! directly at target physical pixel density, while degrading gracefully (zero panic)
//! in headless environments where `fontdb` discovers zero installed fonts.

use cosmic_text::{
    Attrs, Buffer, Color as CosmicColor, Family, FontSystem, Metrics, Shaping, SwashCache,
    SwashContent, Weight, Wrap,
};
use tiny_skia::PixmapMut;

use crate::renderer::InlineChatCompose;

/// Physical placement, color, and clipping parameters for rasterizing shaped text.
#[derive(Debug, Clone, Copy)]
pub(crate) struct TextDrawParams {
    pub origin_px: (f32, f32),
    pub px_scale: f32,
    pub rgba: [u8; 4],
    pub clip: PhysicalClipRect,
}

/// Axis-aligned physical pixel clip rectangle `[min_x, max_x) x [min_y, max_y)`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PhysicalClipRect {
    pub min_x: i32,
    pub min_y: i32,
    pub max_x: i32,
    pub max_y: i32,
}

impl PhysicalClipRect {
    pub fn from_xywh(x: f32, y: f32, w: f32, h: f32, surf_w: u32, surf_h: u32) -> Self {
        let min_x = (x.floor() as i32).clamp(0, surf_w as i32);
        let min_y = (y.floor() as i32).clamp(0, surf_h as i32);
        let max_x = ((x + w).ceil() as i32).clamp(min_x, surf_w as i32);
        let max_y = ((y + h).ceil() as i32).clamp(min_y, surf_h as i32);
        Self {
            min_x,
            min_y,
            max_x,
            max_y,
        }
    }
}

/// Measured multi-line bubble text block in design units.
#[derive(Debug, Clone)]
pub(crate) struct ShapedBubbleBlock {
    pub width_design: f32,
    pub height_design: f32,
    buffer: Option<Buffer>,
}

/// Measured inline-chat composition metrics in design units (plus optional shaped `Buffer`).
#[derive(Debug)]
pub(crate) struct ShapedInlineChat {
    /// Scroll offset in design X units so the active caret stays visible inside `box_width_design`.
    pub scroll_x_design: f32,
    /// Caret X offset in design units (before subtracting `scroll_x_design`).
    pub caret_x_design: f32,
    /// Optional `[start_x, end_x]` of the active IME preedit span in design units (before scroll).
    pub preedit_span_design: Option<(f32, f32)>,
    /// Baseline Y offset in design units inside the text box.
    pub baseline_y_design: f32,
    buffer: Option<Buffer>,
}

/// Persistent `cosmic-text` font discovery and glyph rasterization cache.
pub struct TextEngine {
    font_system: FontSystem,
    swash_cache: SwashCache,
    has_fonts: bool,
}

impl std::fmt::Debug for TextEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextEngine")
            .field("has_fonts", &self.has_fonts)
            .finish_non_exhaustive()
    }
}

impl Default for TextEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl TextEngine {
    /// Initialize `FontSystem` with system fonts discovered via `fontdb`.
    ///
    /// Never fails even when running in a minimal container with zero fonts installed.
    pub fn new() -> Self {
        let font_system = FontSystem::new();
        let has_fonts = !font_system.db().is_empty();
        if !has_fonts {
            tracing::debug!(
                "fontdb discovered no system fonts; text glyphs will be skipped gracefully"
            );
        }
        Self {
            font_system,
            swash_cache: SwashCache::new(),
            has_fonts,
        }
    }

    /// Construct a zero-font `TextEngine` for deterministic headless unit tests.
    pub fn new_headless_empty() -> Self {
        let empty_db = cosmic_text::fontdb::Database::new();
        let font_system = FontSystem::new_with_locale_and_db("en-US".to_string(), empty_db);
        Self {
            font_system,
            swash_cache: SwashCache::new(),
            has_fonts: false,
        }
    }

    /// Returns `true` when at least one font face is available in `fontdb`.
    #[inline]
    pub fn has_fonts(&self) -> bool {
        self.has_fonts
    }

    /// Shape multi-line speech/chat bubble text in design units (`max_lines` capped cleanly).
    pub(crate) fn shape_bubble_text(
        &mut self,
        text: &str,
        font_size_design: f32,
        line_height_design: f32,
        max_width_design: f32,
        max_lines: usize,
    ) -> ShapedBubbleBlock {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return ShapedBubbleBlock {
                width_design: 24.0,
                height_design: line_height_design,
                buffer: None,
            };
        }

        if !self.has_fonts {
            let est_w = estimate_fallback_width(trimmed, font_size_design);
            let lines = ((est_w / max_width_design.max(1.0)).ceil() as usize).clamp(1, max_lines);
            return ShapedBubbleBlock {
                width_design: est_w.min(max_width_design).max(18.0),
                height_design: (lines as f32) * line_height_design,
                buffer: None,
            };
        }

        let metrics = Metrics::new(font_size_design, line_height_design);
        let mut buffer = Buffer::new(&mut self.font_system, metrics);
        {
            let mut borrowed = buffer.borrow_with(&mut self.font_system);
            borrowed.set_wrap(Wrap::WordOrGlyph);
            borrowed.set_size(
                Some(max_width_design),
                Some(line_height_design * (max_lines as f32) + 2.0),
            );
            let attrs = Attrs::new()
                .family(Family::SansSerif)
                .weight(Weight::MEDIUM);
            borrowed.set_text(trimmed, &attrs, Shaping::Advanced, None);
            borrowed.shape_until_scroll(false);
        }

        let mut max_line_w: f32 = 0.0;
        let mut line_count: usize = 0;
        for run in buffer.layout_runs().take(max_lines) {
            max_line_w = max_line_w.max(run.line_w);
            line_count += 1;
        }

        if line_count == 0 || max_line_w <= 0.5 {
            let est_w = estimate_fallback_width(trimmed, font_size_design).min(max_width_design);
            return ShapedBubbleBlock {
                width_design: est_w.max(18.0),
                height_design: line_height_design,
                buffer: Some(buffer),
            };
        }

        ShapedBubbleBlock {
            width_design: max_line_w.min(max_width_design).max(16.0),
            height_design: (line_count as f32) * line_height_design,
            buffer: Some(buffer),
        }
    }

    /// Rasterize a shaped `ShapedBubbleBlock` onto `pixmap`.
    pub(crate) fn draw_shaped_bubble(
        &mut self,
        pixmap: &mut PixmapMut<'_>,
        block: &ShapedBubbleBlock,
        params: TextDrawParams,
        max_lines: usize,
    ) {
        if !self.has_fonts || params.rgba[3] == 0 {
            return;
        }
        let Some(buffer) = &block.buffer else {
            return;
        };
        let base_color = CosmicColor::rgba(
            params.rgba[0],
            params.rgba[1],
            params.rgba[2],
            params.rgba[3],
        );
        for run in buffer.layout_runs().take(max_lines) {
            let baseline_py = params.origin_px.1 + run.line_y * params.px_scale;
            for glyph in run.glyphs {
                let physical = glyph.physical((params.origin_px.0, baseline_py), params.px_scale);
                let color = glyph.color_opt.unwrap_or(base_color);
                self.blit_physical_glyph(pixmap, physical, color, params.rgba[3], params.clip);
            }
        }
    }

    /// Measure and draw a single-line centered badge/name-tag label.
    ///
    /// First returns measured design width via `measure_single_line_width`, and draws via `draw_single_line`.
    pub(crate) fn measure_single_line_width(&mut self, text: &str, font_size_design: f32) -> f32 {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return 0.0;
        }
        if !self.has_fonts {
            return estimate_fallback_width(trimmed, font_size_design);
        }

        let metrics = Metrics::new(font_size_design, font_size_design * 1.3);
        let mut buffer = Buffer::new(&mut self.font_system, metrics);
        {
            let mut borrowed = buffer.borrow_with(&mut self.font_system);
            borrowed.set_wrap(Wrap::None);
            borrowed.set_size(None, Some(font_size_design * 1.6));
            let attrs = Attrs::new()
                .family(Family::SansSerif)
                .weight(Weight::SEMIBOLD);
            borrowed.set_text(trimmed, &attrs, Shaping::Advanced, None);
            borrowed.shape_until_scroll(false);
        }

        let w = buffer.layout_runs().next().map_or(0.0, |r| r.line_w);
        if w > 0.5 {
            w
        } else {
            estimate_fallback_width(trimmed, font_size_design)
        }
    }

    /// Draw a single-line label clipped to `params.clip`.
    pub(crate) fn draw_single_line(
        &mut self,
        pixmap: &mut PixmapMut<'_>,
        text: &str,
        metrics_design: (f32, f32),
        params: TextDrawParams,
    ) {
        self.draw_single_line_weighted(pixmap, text, metrics_design, true, params);
    }

    /// Draw a single-line label with selectable font weight (`SEMIBOLD` vs `MEDIUM`) clipped to `params.clip`.
    pub(crate) fn draw_single_line_weighted(
        &mut self,
        pixmap: &mut PixmapMut<'_>,
        text: &str,
        metrics_design: (f32, f32),
        semibold: bool,
        params: TextDrawParams,
    ) {
        let (font_size_design, line_height_design) = metrics_design;
        let trimmed = text.trim();
        if !self.has_fonts || trimmed.is_empty() || params.rgba[3] == 0 {
            return;
        }

        let metrics = Metrics::new(font_size_design, line_height_design);
        let mut buffer = Buffer::new(&mut self.font_system, metrics);
        {
            let mut borrowed = buffer.borrow_with(&mut self.font_system);
            borrowed.set_wrap(Wrap::None);
            borrowed.set_size(None, Some(line_height_design * 1.4));
            let attrs = Attrs::new().family(Family::SansSerif).weight(if semibold {
                Weight::SEMIBOLD
            } else {
                Weight::MEDIUM
            });
            borrowed.set_text(trimmed, &attrs, Shaping::Advanced, None);
            borrowed.shape_until_scroll(false);
        }

        let base_color = CosmicColor::rgba(
            params.rgba[0],
            params.rgba[1],
            params.rgba[2],
            params.rgba[3],
        );
        if let Some(run) = buffer.layout_runs().next() {
            let baseline_py = params.origin_px.1 + run.line_y * params.px_scale;
            for glyph in run.glyphs {
                let physical = glyph.physical((params.origin_px.0, baseline_py), params.px_scale);
                self.blit_physical_glyph(pixmap, physical, base_color, params.rgba[3], params.clip);
            }
        }
    }

    /// Shape the inline-chat composer line (`before_cursor` + underlined `preedit` + `after_cursor`)
    /// and compute exact caret & preedit underline extents in design coordinates.
    pub(crate) fn shape_inline_chat(
        &mut self,
        compose: &InlineChatCompose,
        font_size_design: f32,
        line_height_design: f32,
        box_width_design: f32,
        normal_rgb: [u8; 3],
        preedit_rgb: [u8; 3],
    ) -> ShapedInlineChat {
        let cursor_idx = compose.clamped_cursor_offset();
        let before = &compose.text[..cursor_idx];
        let after = &compose.text[cursor_idx..];
        let preedit = compose.preedit.as_str();
        let preedit_cursor = compose.clamped_preedit_cursor();
        let baseline_fallback = font_size_design * 1.05;

        if before.is_empty() && preedit.is_empty() && after.is_empty() {
            // Empty composer: render subtle placeholder if fonts exist, caret at x = 0.
            let buffer = if self.has_fonts {
                let metrics = Metrics::new(font_size_design, line_height_design);
                let mut buf = Buffer::new(&mut self.font_system, metrics);
                {
                    let mut borrowed = buf.borrow_with(&mut self.font_system);
                    borrowed.set_wrap(Wrap::None);
                    borrowed.set_size(None, Some(line_height_design * 1.5));
                    let placeholder_attrs = Attrs::new()
                        .family(Family::SansSerif)
                        .color(CosmicColor::rgba(148, 163, 184, 180));
                    borrowed.set_text("说点什么…", &placeholder_attrs, Shaping::Advanced, None);
                    borrowed.shape_until_scroll(false);
                }
                Some(buf)
            } else {
                None
            };
            let baseline_y_design = buffer
                .as_ref()
                .and_then(|b| b.layout_runs().next().map(|r| r.line_y))
                .unwrap_or(baseline_fallback);

            return ShapedInlineChat {
                scroll_x_design: 0.0,
                caret_x_design: 0.0,
                preedit_span_design: None,
                baseline_y_design,
                buffer,
            };
        }

        if !self.has_fonts {
            let before_w = estimate_fallback_width(before, font_size_design);
            let preedit_w = estimate_fallback_width(preedit, font_size_design);
            let preedit_caret_w =
                estimate_fallback_width(&preedit[..preedit_cursor], font_size_design);
            let caret_x = before_w + preedit_caret_w;
            let preedit_span = if !preedit.is_empty() {
                Some((before_w, before_w + preedit_w.max(4.0)))
            } else {
                None
            };
            let scroll_x = compute_chat_scroll_x(caret_x, box_width_design);
            return ShapedInlineChat {
                scroll_x_design: scroll_x,
                caret_x_design: caret_x,
                preedit_span_design: preedit_span,
                baseline_y_design: baseline_fallback,
                buffer: None,
            };
        }

        let metrics = Metrics::new(font_size_design, line_height_design);
        let mut buffer = Buffer::new(&mut self.font_system, metrics);
        let default_attrs = Attrs::new()
            .family(Family::SansSerif)
            .weight(Weight::MEDIUM)
            .color(CosmicColor::rgb(
                normal_rgb[0],
                normal_rgb[1],
                normal_rgb[2],
            ));
        let preedit_attrs = default_attrs
            .clone()
            .color(CosmicColor::rgb(
                preedit_rgb[0],
                preedit_rgb[1],
                preedit_rgb[2],
            ))
            .metadata(1);

        {
            let mut spans: Vec<(&str, Attrs<'_>)> = Vec::with_capacity(3);
            if !before.is_empty() {
                spans.push((before, default_attrs.clone().metadata(0)));
            }
            if !preedit.is_empty() {
                spans.push((preedit, preedit_attrs));
            }
            if !after.is_empty() {
                spans.push((after, default_attrs.clone().metadata(2)));
            }

            let mut borrowed = buffer.borrow_with(&mut self.font_system);
            borrowed.set_wrap(Wrap::None);
            borrowed.set_size(None, Some(line_height_design * 1.5));
            borrowed.set_rich_text(spans, &default_attrs, Shaping::Advanced, None);
            borrowed.shape_until_scroll(false);
        }

        // Combined line byte offsets:
        // [0 .. before.len()) -> before
        // [before.len() .. before.len() + preedit.len()) -> preedit
        let target_caret_byte = before.len() + preedit_cursor;

        let mut baseline_y_design = baseline_fallback;
        let mut pre_min_x = f32::INFINITY;
        let mut pre_max_x = f32::NEG_INFINITY;
        let mut caret_x_design = 0.0_f32;
        let mut saw_any_glyph = false;

        if let Some(run) = buffer.layout_runs().next() {
            baseline_y_design = run.line_y;
            for g in run.glyphs {
                saw_any_glyph = true;
                if g.metadata == 1 {
                    pre_min_x = pre_min_x.min(g.x);
                    pre_max_x = pre_max_x.max(g.x + g.w);
                }
                if g.end <= target_caret_byte {
                    caret_x_design = caret_x_design.max(g.x + g.w);
                } else if g.start < target_caret_byte && g.end > g.start {
                    let frac = ((target_caret_byte - g.start) as f32) / ((g.end - g.start) as f32);
                    caret_x_design = caret_x_design.max(g.x + g.w * frac);
                }
            }
        }

        if !saw_any_glyph {
            let before_w = estimate_fallback_width(before, font_size_design);
            let preedit_w = estimate_fallback_width(preedit, font_size_design);
            let preedit_caret_w =
                estimate_fallback_width(&preedit[..preedit_cursor], font_size_design);
            caret_x_design = before_w + preedit_caret_w;
            if !preedit.is_empty() {
                pre_min_x = before_w;
                pre_max_x = before_w + preedit_w.max(4.0);
            }
        }

        let preedit_span_design = if !preedit.is_empty() && pre_max_x > pre_min_x {
            Some((pre_min_x, pre_max_x))
        } else if !preedit.is_empty() {
            Some((caret_x_design, caret_x_design + 4.0))
        } else {
            None
        };

        let scroll_x_design = compute_chat_scroll_x(caret_x_design, box_width_design);

        ShapedInlineChat {
            scroll_x_design,
            caret_x_design,
            preedit_span_design,
            baseline_y_design,
            buffer: Some(buffer),
        }
    }

    /// Rasterize a shaped `ShapedInlineChat` line onto `pixmap` inside `params.clip`.
    pub(crate) fn draw_shaped_inline_chat(
        &mut self,
        pixmap: &mut PixmapMut<'_>,
        shaped: &ShapedInlineChat,
        params: TextDrawParams,
    ) {
        let alpha_u8 = params.rgba[3];
        if !self.has_fonts || alpha_u8 == 0 {
            return;
        }
        let Some(buffer) = &shaped.buffer else {
            return;
        };
        let fallback_color =
            CosmicColor::rgba(params.rgba[0], params.rgba[1], params.rgba[2], alpha_u8);
        let scrolled_origin_x = params.origin_px.0 - shaped.scroll_x_design * params.px_scale;
        if let Some(run) = buffer.layout_runs().next() {
            let baseline_py = params.origin_px.1 + run.line_y * params.px_scale;
            for glyph in run.glyphs {
                let physical = glyph.physical((scrolled_origin_x, baseline_py), params.px_scale);
                let c = glyph.color_opt.unwrap_or(fallback_color);
                let effective_alpha = ((u32::from(c.a()) * u32::from(alpha_u8) + 127) / 255) as u8;
                self.blit_physical_glyph(pixmap, physical, c, effective_alpha, params.clip);
            }
        }
    }

    /// Blit a single rasterized `SwashImage` glyph onto premultiplied RGBA8 `PixmapMut` using
    /// exact Porter-Duff Source-Over compositing clipped to `clip`.
    fn blit_physical_glyph(
        &mut self,
        pixmap: &mut PixmapMut<'_>,
        physical: cosmic_text::PhysicalGlyph,
        color: CosmicColor,
        alpha_override: u8,
        clip: PhysicalClipRect,
    ) {
        let Some(image) = self
            .swash_cache
            .get_image(&mut self.font_system, physical.cache_key)
        else {
            return;
        };

        let img_w = image.placement.width as i32;
        let img_h = image.placement.height as i32;
        if img_w <= 0 || img_h <= 0 {
            return;
        }

        let dst_x0 = physical.x + image.placement.left;
        let dst_y0 = physical.y - image.placement.top;

        let start_ox = (clip.min_x - dst_x0).max(0);
        let end_ox = (clip.max_x - dst_x0).min(img_w);
        let start_oy = (clip.min_y - dst_y0).max(0);
        let end_oy = (clip.max_y - dst_y0).min(img_h);
        if start_ox >= end_ox || start_oy >= end_oy {
            return;
        }

        let surf_stride = pixmap.width() as usize * 4;
        let dst_bytes = pixmap.data_mut();
        let base_r = u32::from(color.r());
        let base_g = u32::from(color.g());
        let base_b = u32::from(color.b());
        let base_a = u32::from(alpha_override);

        match image.content {
            SwashContent::Mask => {
                for oy in start_oy..end_oy {
                    let dst_row = ((dst_y0 + oy) as usize) * surf_stride;
                    let src_row = (oy as usize) * (img_w as usize);
                    for ox in start_ox..end_ox {
                        let cov = u32::from(image.data[src_row + (ox as usize)]);
                        if cov == 0 {
                            continue;
                        }
                        let sa = (cov * base_a + 127) / 255;
                        if sa == 0 {
                            continue;
                        }
                        let sr_pm = (base_r * sa + 127) / 255;
                        let sg_pm = (base_g * sa + 127) / 255;
                        let sb_pm = (base_b * sa + 127) / 255;
                        let dst_idx = dst_row + ((dst_x0 + ox) as usize) * 4;
                        composite_premultiplied_over(
                            &mut dst_bytes[dst_idx..dst_idx + 4],
                            sr_pm,
                            sg_pm,
                            sb_pm,
                            sa,
                        );
                    }
                }
            }
            SwashContent::Color => {
                for oy in start_oy..end_oy {
                    let dst_row = ((dst_y0 + oy) as usize) * surf_stride;
                    let src_row = (oy as usize) * (img_w as usize) * 4;
                    for ox in start_ox..end_ox {
                        let si = src_row + (ox as usize) * 4;
                        let raw_a = u32::from(image.data[si + 3]);
                        if raw_a == 0 {
                            continue;
                        }
                        let sa = (raw_a * base_a + 127) / 255;
                        if sa == 0 {
                            continue;
                        }
                        let sr_pm = (u32::from(image.data[si]) * sa + 127) / 255;
                        let sg_pm = (u32::from(image.data[si + 1]) * sa + 127) / 255;
                        let sb_pm = (u32::from(image.data[si + 2]) * sa + 127) / 255;
                        let dst_idx = dst_row + ((dst_x0 + ox) as usize) * 4;
                        composite_premultiplied_over(
                            &mut dst_bytes[dst_idx..dst_idx + 4],
                            sr_pm,
                            sg_pm,
                            sb_pm,
                            sa,
                        );
                    }
                }
            }
            SwashContent::SubpixelMask => {
                for oy in start_oy..end_oy {
                    let dst_row = ((dst_y0 + oy) as usize) * surf_stride;
                    let src_row = (oy as usize) * (img_w as usize) * 4;
                    for ox in start_ox..end_ox {
                        let si = src_row + (ox as usize) * 4;
                        let cov = (u32::from(image.data[si])
                            + u32::from(image.data[si + 1])
                            + u32::from(image.data[si + 2]))
                            / 3;
                        if cov == 0 {
                            continue;
                        }
                        let sa = (cov * base_a + 127) / 255;
                        if sa == 0 {
                            continue;
                        }
                        let sr_pm = (base_r * sa + 127) / 255;
                        let sg_pm = (base_g * sa + 127) / 255;
                        let sb_pm = (base_b * sa + 127) / 255;
                        let dst_idx = dst_row + ((dst_x0 + ox) as usize) * 4;
                        composite_premultiplied_over(
                            &mut dst_bytes[dst_idx..dst_idx + 4],
                            sr_pm,
                            sg_pm,
                            sb_pm,
                            sa,
                        );
                    }
                }
            }
        }
    }
}

#[inline]
fn composite_premultiplied_over(dst: &mut [u8], sr_pm: u32, sg_pm: u32, sb_pm: u32, sa: u32) {
    let inv_sa = 255 - sa;
    let out_a = (sa + (u32::from(dst[3]) * inv_sa + 127) / 255).min(255);
    dst[0] = (sr_pm + (u32::from(dst[0]) * inv_sa + 127) / 255).min(out_a) as u8;
    dst[1] = (sg_pm + (u32::from(dst[1]) * inv_sa + 127) / 255).min(out_a) as u8;
    dst[2] = (sb_pm + (u32::from(dst[2]) * inv_sa + 127) / 255).min(out_a) as u8;
    dst[3] = out_a as u8;
}

/// Width heuristic used only when running headless without any system fonts installed.
fn estimate_fallback_width(s: &str, font_size: f32) -> f32 {
    let mut units = 0.0_f32;
    for ch in s.chars() {
        if ch.is_ascii() {
            units += 0.56;
        } else {
            units += 1.0;
        }
    }
    units * font_size
}

#[inline]
fn compute_chat_scroll_x(caret_x: f32, box_width: f32) -> f32 {
    let keep_visible = (box_width - 10.0).max(16.0);
    if caret_x > keep_visible {
        caret_x - keep_visible
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composite_premultiplied_over_preserves_rgb_le_alpha_invariant() {
        for sa in (0..=255_u32).step_by(17) {
            for sr_pm in [0, sa / 2, sa, sa.saturating_add(2).min(255)] {
                for dst_a in (0..=255_u8).step_by(15) {
                    for dst_c in [0, dst_a / 2, dst_a] {
                        let mut px = [dst_c, dst_c, dst_c, dst_a];
                        composite_premultiplied_over(&mut px, sr_pm, sr_pm, sr_pm, sa);
                        assert!(px[0] <= px[3], "r={} > a={}", px[0], px[3]);
                        assert!(px[1] <= px[3], "g={} > a={}", px[1], px[3]);
                        assert!(px[2] <= px[3], "b={} > a={}", px[2], px[3]);
                    }
                }
            }
        }
    }
}
