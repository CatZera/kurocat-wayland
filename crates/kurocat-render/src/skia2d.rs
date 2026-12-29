//! `TinySkia2dRenderer`: procedural 2D `PetRenderer` backend using `tiny-skia` and `cosmic-text` (ADR 0007).

use kurocat_core::ContextMenuState;
use tiny_skia::{Color, Pixmap};

use crate::cat_draw::{
    draw_scene, has_active_3d_scene_overlays, has_active_scene_overlays,
    render_3d_scene_overlays_into, render_scene_overlays_into,
};
use crate::context_menu::{draw_context_menu_into, render_context_menu};
use crate::hit_mask::{compute_analytic_hit_mask_tiled, DEFAULT_HIT_TILE_LOGICAL_PX};
use crate::renderer::{
    copy_rgba_to_argb8888_le, logical_size_from_physical, sanitize_scale, LogicalRect, PetRenderer,
    PresentError, PresentGeometry, RenderScene, RenderSurface, RenderedFrame, SurfacePresenter,
};
use crate::sticker2d::Sticker2dCache;
use crate::text::TextEngine;

/// Procedural 2D `tiny-skia` implementation of `PetRenderer` (ADR 0007).
///
/// Caches `cosmic-text` font discovery, rasterized `swash` glyphs, decoded `sticker_2d`
/// premultiplied `Pixmap`s, and a reusable scratch `Pixmap` across frames so `wl_shm`
/// presentation avoids per-frame heap allocation and performs zero pixel readback for click-through.
#[derive(Debug)]
pub struct TinySkia2dRenderer {
    text_engine: TextEngine,
    sticker_cache: Sticker2dCache,
    hit_tile_logical_px: i32,
    scratch_pixmap: Option<Pixmap>,
    menu_scratch_pixmap: Option<Pixmap>,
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
            sticker_cache: Sticker2dCache::new(),
            hit_tile_logical_px: DEFAULT_HIT_TILE_LOGICAL_PX,
            scratch_pixmap: None,
            menu_scratch_pixmap: None,
        }
    }

    /// Create a `TinySkia2dRenderer` backed by an empty font database (for headless zero-font tests).
    pub fn new_headless_empty() -> Self {
        Self {
            text_engine: TextEngine::new_headless_empty(),
            sticker_cache: Sticker2dCache::new(),
            hit_tile_logical_px: DEFAULT_HIT_TILE_LOGICAL_PX,
            scratch_pixmap: None,
            menu_scratch_pixmap: None,
        }
    }

    /// Number of currently cached decoded `sticker_2d` premultiplied `Pixmap`s.
    #[cfg(test)]
    pub(crate) fn cached_sticker_count(&self) -> usize {
        self.sticker_cache.ready_asset_count()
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

    /// Returns `true` when `scene` has any visible 2D overlay (including 2D fish name tag).
    #[inline]
    pub fn has_active_overlays(&self, scene: &RenderScene) -> bool {
        has_active_scene_overlays(scene)
    }

    /// Returns `true` when `scene` has any visible 2D overlay requiring a 3D **Overlay Quad** pass
    /// (excluding collar-hung `name_tag`, which is UV-mapped natively on the 3D fish plaque).
    #[inline]
    pub fn has_active_3d_overlays(&self, scene: &RenderScene) -> bool {
        has_active_3d_scene_overlays(scene)
    }

    /// Render only the active 2D overlays (speech bubble, `zwp_text_input_v3` inline chat bar,
    /// floating keycap bubbles, name tag pill, and `Guest Typing Feedback` badge) onto a
    /// transparent premultiplied RGBA8 [`RenderSurface`].
    ///
    /// Returns `None` immediately (zero allocation, 0% CPU cost) when no overlays are active.
    pub fn render_scene_overlays(
        &mut self,
        scene: &RenderScene,
        physical_w: u32,
        physical_h: u32,
        scale: f32,
    ) -> Option<RenderSurface> {
        if physical_w == 0 || physical_h == 0 || !has_active_scene_overlays(scene) {
            return None;
        }
        let clean_scale = sanitize_scale(scale);
        let (logical_w, logical_h) =
            logical_size_from_physical(physical_w, physical_h, clean_scale);
        let mut pixmap = Pixmap::new(physical_w, physical_h)?;
        if !render_scene_overlays_into(
            &mut pixmap,
            &mut self.text_engine,
            scene,
            logical_w as f32,
            logical_h as f32,
        ) {
            return None;
        }
        Some(RenderSurface::from_premultiplied_rgba8(
            physical_w,
            physical_h,
            pixmap.take(),
        ))
    }

    /// Render only the active 3D **Overlay Quad** layers (speech bubble, `zwp_text_input_v3`
    /// inline chat bar, floating keycap bubbles, guest nickname pill, and **Guest Typing Feedback**
    /// badge — excluding collar-hung `name_tag`) onto a transparent premultiplied RGBA8 [`RenderSurface`].
    ///
    /// Returns `None` immediately (zero allocation, 0% CPU cost) when idle or when only `name_tag` is set.
    pub fn render_3d_scene_overlays(
        &mut self,
        scene: &RenderScene,
        physical_w: u32,
        physical_h: u32,
        scale: f32,
    ) -> Option<RenderSurface> {
        if physical_w == 0 || physical_h == 0 || !has_active_3d_scene_overlays(scene) {
            return None;
        }
        let clean_scale = sanitize_scale(scale);
        let (logical_w, logical_h) =
            logical_size_from_physical(physical_w, physical_h, clean_scale);
        let mut pixmap = Pixmap::new(physical_w, physical_h)?;
        if !render_3d_scene_overlays_into(
            &mut pixmap,
            &mut self.text_engine,
            scene,
            logical_w as f32,
            logical_h as f32,
        ) {
            return None;
        }
        Some(RenderSurface::from_premultiplied_rgba8(
            physical_w,
            physical_h,
            pixmap.take(),
        ))
    }

    /// Zero-allocation internal fast path rendering active 3D **Overlay Quad** layers into
    /// `self.scratch_pixmap` (excluding collar `name_tag`, which renders natively on the 3D fish
    /// plaque) and borrowing the premultiplied RGBA8 byte slice for direct `glTexSubImage2D` upload.
    #[cfg(feature = "renderer-3d")]
    pub(crate) fn render_3d_scene_overlays_borrowed(
        &mut self,
        scene: &RenderScene,
        physical_w: u32,
        physical_h: u32,
        logical_w: i32,
        logical_h: i32,
    ) -> Option<&[u8]> {
        if physical_w == 0 || physical_h == 0 || !has_active_3d_scene_overlays(scene) {
            return None;
        }

        let reuse_existing = self
            .scratch_pixmap
            .as_ref()
            .is_some_and(|p| p.width() == physical_w && p.height() == physical_h);
        if reuse_existing {
            if let Some(pixmap) = &mut self.scratch_pixmap {
                pixmap.fill(Color::TRANSPARENT);
            }
        } else {
            self.scratch_pixmap = Pixmap::new(physical_w, physical_h);
        }

        let pixmap = self.scratch_pixmap.as_mut()?;
        if !render_3d_scene_overlays_into(
            pixmap,
            &mut self.text_engine,
            scene,
            logical_w as f32,
            logical_h as f32,
        ) {
            return None;
        }
        Some(pixmap.data())
    }

    /// Render `menu` onto a standalone premultiplied RGBA8 [`RenderSurface`] using the cached
    /// `cosmic-text` font database and `swash` glyph cache.
    pub fn render_context_menu_surface(
        &mut self,
        menu: &ContextMenuState,
        physical_w: u32,
        physical_h: u32,
        scale: f32,
    ) -> RenderSurface {
        render_context_menu(&mut self.text_engine, menu, physical_w, physical_h, scale)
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
            Some(&mut self.sticker_cache),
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

        draw_scene(
            pixmap,
            &mut self.text_engine,
            Some(&mut self.sticker_cache),
            scene,
            lw as f32,
            lh as f32,
        );

        let rgba_bytes = pixmap.data();
        presenter.present_shm_argb8888(pw, ph, &mut |dst| {
            copy_rgba_to_argb8888_le(rgba_bytes, dst);
        })
    }

    fn present_context_menu(
        &mut self,
        menu: &ContextMenuState,
        geometry: PresentGeometry,
        presenter: &mut dyn SurfacePresenter,
    ) -> Result<(), PresentError> {
        let pw = geometry.physical_width;
        let ph = geometry.physical_height;
        if pw == 0 || ph == 0 {
            return Ok(());
        }

        let reuse_existing = self
            .menu_scratch_pixmap
            .as_ref()
            .is_some_and(|p| p.width() == pw && p.height() == ph);
        if !reuse_existing {
            self.menu_scratch_pixmap = Pixmap::new(pw, ph);
        }

        let Some(pixmap) = &mut self.menu_scratch_pixmap else {
            return Ok(());
        };

        draw_context_menu_into(pixmap, &mut self.text_engine, menu);

        let rgba_bytes = pixmap.data();
        presenter.present_shm_argb8888(pw, ph, &mut |dst| {
            copy_rgba_to_argb8888_le(rgba_bytes, dst);
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context_menu::layout_context_menu;
    use crate::renderer::PresentSurfaceId;
    use kurocat_core::{ContextMenuTarget, DaemonSnapshot, PetState};

    struct NoopShmPresenter;
    impl SurfacePresenter for NoopShmPresenter {
        fn present_shm_argb8888(
            &mut self,
            physical_w: u32,
            physical_h: u32,
            fill_argb_le: &mut dyn FnMut(&mut [u8]),
        ) -> Result<(), PresentError> {
            let mut buf = vec![0_u8; (physical_w * physical_h * 4) as usize];
            fill_argb_le(&mut buf);
            Ok(())
        }
    }

    #[test]
    fn present_context_menu_uses_dedicated_menu_scratch_pixmap_without_thrashing_pet_scratch() {
        let mut renderer = TinySkia2dRenderer::new_headless_empty();
        let mut presenter = NoopShmPresenter;
        let scene = RenderScene::main(PetState::new("black"));
        let snap = DaemonSnapshot::default();
        let menu = ContextMenuState::new(ContextMenuTarget::Main, &snap);
        let (mw, mh) = layout_context_menu(&menu).logical_size();

        renderer
            .present_frame(
                &scene,
                PresentGeometry::from_physical(PresentSurfaceId(1), 630, 660, 2.0),
                &mut presenter,
            )
            .expect("present pet frame");
        let pet_ptr_before = renderer
            .scratch_pixmap
            .as_ref()
            .expect("pet scratch allocated")
            .data()
            .as_ptr();

        renderer
            .present_context_menu(
                &menu,
                PresentGeometry::from_physical(PresentSurfaceId(101), mw * 2, mh * 2, 2.0),
                &mut presenter,
            )
            .expect("present context menu popup");

        let pet_scratch = renderer.scratch_pixmap.as_ref().unwrap();
        let menu_scratch = renderer.menu_scratch_pixmap.as_ref().unwrap();
        assert_eq!((pet_scratch.width(), pet_scratch.height()), (630, 660));
        assert_eq!(pet_scratch.data().as_ptr(), pet_ptr_before);
        assert_eq!(
            (menu_scratch.width(), menu_scratch.height()),
            (mw * 2, mh * 2)
        );
    }
}
