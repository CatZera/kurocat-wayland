//! `TinySkia2dRenderer`: procedural 2D `PetRenderer` backend using `tiny-skia` and `cosmic-text` (ADR 0007).

use tiny_skia::{Color, Pixmap};

use crate::cat_draw::draw_scene;
use crate::hit_mask::{compute_analytic_hit_mask_tiled, DEFAULT_HIT_TILE_LOGICAL_PX};
use crate::renderer::{
    copy_rgba_to_argb8888_le, logical_size_from_physical, sanitize_scale, LogicalRect, PetRenderer,
    PresentError, PresentGeometry, RenderScene, RenderSurface, RenderedFrame, SurfacePresenter,
};
use crate::text::TextEngine;

/// Procedural 2D `tiny-skia` implementation of `PetRenderer` (ADR 0007).
///
/// Caches `cosmic-text` font discovery, rasterized `swash` glyphs, and a reusable scratch
/// `Pixmap` across frames so `wl_shm` presentation avoids per-frame heap allocation and
/// performs zero pixel readback for click-through.
#[derive(Debug)]
pub struct TinySkia2dRenderer {
    text_engine: TextEngine,
    hit_tile_logical_px: i32,
    scratch_pixmap: Option<Pixmap>,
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
            hit_tile_logical_px: DEFAULT_HIT_TILE_LOGICAL_PX,
            scratch_pixmap: None,
        }
    }

    /// Create a `TinySkia2dRenderer` backed by an empty font database (for headless zero-font tests).
    pub fn new_headless_empty() -> Self {
        Self {
            text_engine: TextEngine::new_headless_empty(),
            hit_tile_logical_px: DEFAULT_HIT_TILE_LOGICAL_PX,
            scratch_pixmap: None,
        }
    }

    /// Customize the logical tile granularity (`1..=64` px) used when generating the **Analytic Hit-Mask**.
    pub fn with_hit_tile_size(mut self, tile_size_logical: i32) -> Self {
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
    fn hit_mask(&self, scene: &RenderScene, logical_w: i32, logical_h: i32) -> Vec<LogicalRect> {
        compute_analytic_hit_mask_tiled(scene, logical_w, logical_h, self.hit_tile_logical_px)
    }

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
        let hit_mask = self.hit_mask(scene, logical_w, logical_h);

        RenderedFrame {
            surface: RenderSurface::from_premultiplied_rgba8(physical_w, physical_h, pixels),
            logical_width: logical_w,
            logical_height: logical_h,
            scale: clean_scale,
            hit_mask,
        }
    }

    fn present_frame(
        &mut self,
        scene: &RenderScene,
        geometry: PresentGeometry,
        presenter: &mut dyn SurfacePresenter,
    ) -> Result<(), PresentError> {
        let pw = geometry.physical_width;
        let ph = geometry.physical_height;
        if pw == 0 || ph == 0 {
            return Ok(());
        }

        let (lw, lh) = if geometry.logical_width > 0 && geometry.logical_height > 0 {
            (geometry.logical_width, geometry.logical_height)
        } else {
            logical_size_from_physical(pw, ph, geometry.scale)
        };

        let reuse_existing = self
            .scratch_pixmap
            .as_ref()
            .is_some_and(|p| p.width() == pw && p.height() == ph);
        if reuse_existing {
            if let Some(pixmap) = &mut self.scratch_pixmap {
                pixmap.fill(Color::TRANSPARENT);
            }
        } else {
            self.scratch_pixmap = Pixmap::new(pw, ph);
        }

        let Some(pixmap) = &mut self.scratch_pixmap else {
            return Ok(());
        };

        draw_scene(pixmap, &mut self.text_engine, scene, lw as f32, lh as f32);

        let rgba_bytes = pixmap.data();
        presenter.present_shm_argb8888(pw, ph, &mut |dst| {
            copy_rgba_to_argb8888_le(rgba_bytes, dst);
        })
    }
}
