//! `TinySkia2dRenderer`: Phase 1 `PetRenderer` backend using `tiny-skia` and `cosmic-text`.

use tiny_skia::Pixmap;

use crate::cat_draw::draw_scene;
use crate::hit_mask::{
    decompose_alpha_hit_mask, DEFAULT_HIT_ALPHA_THRESHOLD, DEFAULT_HIT_TILE_LOGICAL_PX,
};
use crate::renderer::{
    logical_size_from_physical, sanitize_scale, PetRenderer, RenderScene, RenderSurface,
    RenderedFrame,
};
use crate::text::TextEngine;

/// Procedural 2D `tiny-skia` implementation of `PetRenderer` (ADR 0003).
///
/// Caches `cosmic-text` font discovery and rasterized `swash` glyphs across frames
/// and renders directly at arbitrary physical fractional-DPI resolutions with zero bitmap upscaling.
#[derive(Debug)]
pub struct TinySkia2dRenderer {
    text_engine: TextEngine,
    hit_alpha_threshold: u8,
    hit_tile_logical_px: i32,
}

impl Default for TinySkia2dRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl TinySkia2dRenderer {
    /// Create a new `TinySkia2dRenderer` discovering available system fonts via `fontdb`.
    pub fn new() -> Self {
        Self {
            text_engine: TextEngine::new(),
            hit_alpha_threshold: DEFAULT_HIT_ALPHA_THRESHOLD,
            hit_tile_logical_px: DEFAULT_HIT_TILE_LOGICAL_PX,
        }
    }

    /// Create a `TinySkia2dRenderer` backed by an empty font database (for headless zero-font tests).
    pub fn new_headless_empty() -> Self {
        Self {
            text_engine: TextEngine::new_headless_empty(),
            hit_alpha_threshold: DEFAULT_HIT_ALPHA_THRESHOLD,
            hit_tile_logical_px: DEFAULT_HIT_TILE_LOGICAL_PX,
        }
    }

    /// Customize the pixel-alpha threshold and logical tile size used when generating `hit_mask`.
    pub fn with_hit_mask_config(mut self, alpha_threshold: u8, tile_size_logical: i32) -> Self {
        self.hit_alpha_threshold = alpha_threshold.max(1);
        self.hit_tile_logical_px = tile_size_logical.clamp(1, 64);
        self
    }

    /// Returns `true` if `fontdb` discovered at least one usable system font.
    #[inline]
    pub fn has_system_fonts(&self) -> bool {
        self.text_engine.has_fonts()
    }
}

impl PetRenderer for TinySkia2dRenderer {
    fn render_frame(
        &mut self,
        scene: &RenderScene,
        physical_w: u32,
        physical_h: u32,
        scale: f32,
    ) -> RenderedFrame {
        let clean_scale = sanitize_scale(scale);
        if physical_w == 0 || physical_h == 0 {
            return RenderedFrame {
                surface: RenderSurface::new(0, 0),
                logical_width: 0,
                logical_height: 0,
                scale: clean_scale,
                hit_mask: Vec::new(),
            };
        }

        let (logical_w, logical_h) =
            logical_size_from_physical(physical_w, physical_h, clean_scale);

        let Some(mut pixmap) = Pixmap::new(physical_w, physical_h) else {
            return RenderedFrame {
                surface: RenderSurface::new(0, 0),
                logical_width: logical_w,
                logical_height: logical_h,
                scale: clean_scale,
                hit_mask: Vec::new(),
            };
        };

        draw_scene(
            &mut pixmap,
            &mut self.text_engine,
            scene,
            logical_w as f32,
            logical_h as f32,
        );

        let pixels = pixmap.take();
        let hit_mask = decompose_alpha_hit_mask(
            &pixels,
            physical_w,
            physical_h,
            logical_w,
            logical_h,
            self.hit_alpha_threshold,
            self.hit_tile_logical_px,
        );

        RenderedFrame {
            surface: RenderSurface::from_premultiplied_rgba8(physical_w, physical_h, pixels),
            logical_width: logical_w,
            logical_height: logical_h,
            scale: clean_scale,
            hit_mask,
        }
    }
}
