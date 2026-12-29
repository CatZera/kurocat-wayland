//! `HybridPetRenderer`: runtime-switchable `2D (tiny-skia) <-> 3D (EGL/GLES 3.0)` `PetRenderer`
//! with automatic silent fallback to 2D when `dlopen` or EGL/GLES 3.0 initialization fails (ADR 0007, ADR 0010).

use kurocat_core::{ContextMenuState, RenderMode};

#[cfg(feature = "renderer-3d")]
use crate::egl3d::Egl3dRenderer;
#[cfg(feature = "renderer-3d")]
use crate::renderer::logical_size_from_physical;
use crate::renderer::{
    HitZone, LogicalRect, PetRenderer, PresentError, PresentGeometry, PresentSurfaceId,
    RenderScene, RenderSurface, RenderedFrame, SurfacePresenter,
};
use crate::skia2d::TinySkia2dRenderer;

#[cfg(not(feature = "renderer-3d"))]
const COMPILE_TIME_2D_FALLBACK_NOTICE: &str =
    "当前构建未启用 renderer-3d 特性，已自动回退至 2D (CPU) 渲染 · 3D renderer disabled at compile time; using 2D fallback.";

/// Runtime-switchable `PetRenderer` combining `TinySkia2dRenderer` (`wl_shm`) and optional
/// `Egl3dRenderer` (`wayland-egl` + `glow` OpenGL ES 3.0) behind a single presentation seam.
#[derive(Debug)]
pub struct HybridPetRenderer {
    skia_2d: TinySkia2dRenderer,
    #[cfg(feature = "renderer-3d")]
    egl_3d: Egl3dRenderer,
    desired_mode: RenderMode,
    active_mode: RenderMode,
    three_d_failed: bool,
    fallback_notice: Option<String>,
}

impl Default for HybridPetRenderer {
    fn default() -> Self {
        Self::new(RenderMode::TwoD)
    }
}

impl HybridPetRenderer {
    /// Create a `HybridPetRenderer` targeting `initial_mode`.
    pub fn new(initial_mode: RenderMode) -> Self {
        #[cfg(feature = "renderer-3d")]
        {
            Self {
                skia_2d: TinySkia2dRenderer::new(),
                egl_3d: Egl3dRenderer::new(),
                desired_mode: initial_mode,
                active_mode: initial_mode,
                three_d_failed: false,
                fallback_notice: None,
            }
        }

        #[cfg(not(feature = "renderer-3d"))]
        {
            let (active_mode, three_d_failed, fallback_notice) =
                if initial_mode == RenderMode::ThreeD {
                    (
                        RenderMode::TwoD,
                        true,
                        Some(COMPILE_TIME_2D_FALLBACK_NOTICE.to_string()),
                    )
                } else {
                    (RenderMode::TwoD, false, None)
                };
            Self {
                skia_2d: TinySkia2dRenderer::new(),
                desired_mode: initial_mode,
                active_mode,
                three_d_failed,
                fallback_notice,
            }
        }
    }

    /// Create a `HybridPetRenderer` with custom dynamic EGL / `wayland-egl` SONAME candidates
    /// (used by headless unit tests to deterministically exercise `dlopen` failure fallback).
    #[cfg(feature = "renderer-3d")]
    pub fn with_egl_lib_candidates(
        initial_mode: RenderMode,
        egl_candidates: &[&str],
        wl_egl_candidates: &[&str],
    ) -> Self {
        Self {
            skia_2d: TinySkia2dRenderer::new(),
            egl_3d: Egl3dRenderer::with_lib_candidates(egl_candidates, wl_egl_candidates),
            desired_mode: initial_mode,
            active_mode: initial_mode,
            three_d_failed: false,
            fallback_notice: None,
        }
    }

    /// Create a `HybridPetRenderer` wrapping an injected `Egl3dRenderer` (unit-test seam).
    #[cfg(all(test, feature = "renderer-3d"))]
    pub(crate) fn with_test_egl_3d(initial_mode: RenderMode, egl_3d: Egl3dRenderer) -> Self {
        Self {
            skia_2d: TinySkia2dRenderer::new(),
            egl_3d,
            desired_mode: initial_mode,
            active_mode: initial_mode,
            three_d_failed: false,
            fallback_notice: None,
        }
    }

    #[cfg(all(test, feature = "renderer-3d"))]
    pub(crate) fn has_3d_surface(&self, surface_id: PresentSurfaceId) -> bool {
        self.egl_3d.has_surface(surface_id)
    }

    /// User-configured target [`RenderMode`] (`"2d" | "3d"`).
    #[inline]
    pub fn desired_mode(&self) -> RenderMode {
        self.desired_mode
    }

    /// Currently active runtime [`RenderMode`] (`TwoD` when 2D is selected or when 3D fell back).
    #[inline]
    pub fn active_mode(&self) -> RenderMode {
        self.active_mode
    }

    /// Human-readable status notice when `desired_mode == ThreeD` fell back silently to `TwoD`.
    #[inline]
    pub fn fallback_notice(&self) -> Option<&str> {
        self.fallback_notice.as_deref()
    }

    /// Switch the target [`RenderMode`] at runtime without restarting the daemon.
    ///
    /// Callers owning mapped Wayland surfaces MUST call `WaylandShell::release_all_surfaces`
    /// strictly before invoking `set_desired_mode` so any active `EGLSurface` / `wl_egl_window`
    /// or cached `wl_shm` buffers are released cleanly before the new backend presents.
    ///
    /// Returns `true` if the desired or active backend state changed.
    pub fn set_desired_mode(&mut self, mode: RenderMode) -> bool {
        let prev_state = (
            self.desired_mode,
            self.active_mode,
            self.three_d_failed,
            self.fallback_notice.is_some(),
        );

        self.desired_mode = mode;
        match mode {
            RenderMode::TwoD => {
                self.active_mode = RenderMode::TwoD;
                self.three_d_failed = false;
                self.fallback_notice = None;
            }
            RenderMode::ThreeD => {
                #[cfg(feature = "renderer-3d")]
                {
                    self.active_mode = RenderMode::ThreeD;
                    self.three_d_failed = false;
                    self.fallback_notice = None;
                }
                #[cfg(not(feature = "renderer-3d"))]
                {
                    self.active_mode = RenderMode::TwoD;
                    self.three_d_failed = true;
                    self.fallback_notice = Some(COMPILE_TIME_2D_FALLBACK_NOTICE.to_string());
                }
            }
        }

        let next_state = (
            self.desired_mode,
            self.active_mode,
            self.three_d_failed,
            self.fallback_notice.is_some(),
        );
        prev_state != next_state
    }

    /// Render only the active 2D overlays for `scene` onto a transparent premultiplied RGBA8 surface
    /// (returning `None` when idle).
    pub fn render_scene_overlays(
        &mut self,
        scene: &RenderScene,
        physical_w: u32,
        physical_h: u32,
        scale: f32,
    ) -> Option<RenderSurface> {
        self.skia_2d
            .render_scene_overlays(scene, physical_w, physical_h, scale)
    }

    /// Returns `true` when `scene` has active 3D **Overlay Quad** elements (excluding collar `name_tag`).
    #[inline]
    pub fn has_active_3d_overlays(&self, scene: &RenderScene) -> bool {
        self.skia_2d.has_active_3d_overlays(scene)
    }

    /// Render only the active 3D **Overlay Quad** elements for `scene` (returning `None` when idle
    /// or when only `name_tag` is set).
    pub fn render_3d_scene_overlays(
        &mut self,
        scene: &RenderScene,
        physical_w: u32,
        physical_h: u32,
        scale: f32,
    ) -> Option<RenderSurface> {
        self.skia_2d
            .render_3d_scene_overlays(scene, physical_w, physical_h, scale)
    }
}

impl PetRenderer for HybridPetRenderer {
    fn hit_mask(&self, scene: &RenderScene, logical_w: i32, logical_h: i32) -> Vec<LogicalRect> {
        self.skia_2d.hit_mask(scene, logical_w, logical_h)
    }

    fn render_frame(
        &mut self,
        scene: &RenderScene,
        physical_w: u32,
        physical_h: u32,
        scale: f32,
    ) -> RenderedFrame {
        self.skia_2d
            .render_frame(scene, physical_w, physical_h, scale)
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

        #[cfg(feature = "renderer-3d")]
        if self.desired_mode == RenderMode::ThreeD && !self.three_d_failed {
            let (lw, lh) = if geometry.logical_width > 0 && geometry.logical_height > 0 {
                (geometry.logical_width, geometry.logical_height)
            } else {
                logical_size_from_physical(pw, ph, geometry.scale)
            };

            let skia_2d = &mut self.skia_2d;
            let egl_3d = &mut self.egl_3d;
            let overlay_slice = skia_2d.render_3d_scene_overlays_borrowed(scene, pw, ph, lw, lh);

            let egl_res = presenter.present_wayland_egl(pw, ph, &mut |handles| {
                egl_3d
                    .present_on_wayland(handles, geometry, scene, overlay_slice)
                    .map_err(PresentError::new)
            });

            match egl_res {
                Ok(()) => {
                    self.active_mode = RenderMode::ThreeD;
                    self.fallback_notice = None;
                    return Ok(());
                }
                Err(err) => {
                    tracing::warn!(
                        "3D EGL/GLES 3.0 presentation failed ({err}); falling back silently to tiny-skia 2D"
                    );
                    self.egl_3d.release_all_surfaces();
                    self.three_d_failed = true;
                    self.active_mode = RenderMode::TwoD;
                    self.fallback_notice = Some(format!(
                        "3D (EGL/GLES 3.0) 不可用，已自动回退至 2D (CPU) 渲染：{err}"
                    ));
                }
            }
        }

        #[cfg(not(feature = "renderer-3d"))]
        if self.desired_mode == RenderMode::ThreeD && !self.three_d_failed {
            self.three_d_failed = true;
            self.active_mode = RenderMode::TwoD;
            self.fallback_notice = Some(COMPILE_TIME_2D_FALLBACK_NOTICE.to_string());
        }

        self.skia_2d.present_frame(scene, geometry, presenter)
    }

    fn present_context_menu(
        &mut self,
        menu: &ContextMenuState,
        geometry: PresentGeometry,
        presenter: &mut dyn SurfacePresenter,
    ) -> Result<(), PresentError> {
        self.skia_2d.present_context_menu(menu, geometry, presenter)
    }

    fn release_surface(&mut self, surface_id: PresentSurfaceId) {
        self.skia_2d.release_surface(surface_id);
        #[cfg(feature = "renderer-3d")]
        self.egl_3d.release_surface(surface_id);
    }

    fn hit_test(
        &self,
        scene: &RenderScene,
        logical_x: f32,
        logical_y: f32,
        logical_w: f32,
        logical_h: f32,
    ) -> HitZone {
        self.skia_2d
            .hit_test(scene, logical_x, logical_y, logical_w, logical_h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::renderer::WaylandEglHandles;
    use kurocat_core::PetState;

    struct FakeFallbackPresenter {
        shm_frames: usize,
        egl_attempts: usize,
        allow_wayland_egl_hook: bool,
        last_shm_bytes: Vec<u8>,
    }

    impl FakeFallbackPresenter {
        fn new(allow_wayland_egl_hook: bool) -> Self {
            Self {
                shm_frames: 0,
                egl_attempts: 0,
                allow_wayland_egl_hook,
                last_shm_bytes: Vec::new(),
            }
        }
    }

    impl SurfacePresenter for FakeFallbackPresenter {
        fn present_shm_argb8888(
            &mut self,
            physical_w: u32,
            physical_h: u32,
            fill_argb_le: &mut dyn FnMut(&mut [u8]),
        ) -> Result<(), PresentError> {
            self.shm_frames += 1;
            self.last_shm_bytes
                .resize((physical_w * physical_h * 4) as usize, 0);
            fill_argb_le(&mut self.last_shm_bytes);
            Ok(())
        }

        fn present_wayland_egl(
            &mut self,
            _physical_w: u32,
            _physical_h: u32,
            present_egl: &mut dyn FnMut(WaylandEglHandles) -> Result<(), PresentError>,
        ) -> Result<(), PresentError> {
            self.egl_attempts += 1;
            if !self.allow_wayland_egl_hook {
                return Err(PresentError::message("mock presenter disabled EGL"));
            }
            // Non-null sentinel pointers so `Egl3dRenderer` proceeds into `DynamicEglLibs::open_paths`
            let sentinel_display = core::ptr::NonNull::<u8>::dangling().as_ptr().cast();
            let sentinel_surface = core::ptr::NonNull::<u8>::dangling().as_ptr().cast();
            present_egl(WaylandEglHandles {
                surface_id: PresentSurfaceId(1),
                wl_display: sentinel_display,
                wl_surface: sentinel_surface,
            })
        }
    }

    #[test]
    fn hybrid_renderer_falls_back_silently_to_2d_with_notice_when_presenter_rejects_egl() {
        let mut renderer = HybridPetRenderer::new(RenderMode::ThreeD);
        let mut presenter = FakeFallbackPresenter::new(false);
        let scene = RenderScene::main(PetState::new("black"));
        let geom = PresentGeometry::from_physical(PresentSurfaceId(1), 315, 330, 1.0);

        renderer
            .present_frame(&scene, geom, &mut presenter)
            .expect("fallback to 2D SHM must succeed without error");

        assert_eq!(renderer.desired_mode(), RenderMode::ThreeD);
        assert_eq!(renderer.active_mode(), RenderMode::TwoD);
        assert_eq!(presenter.shm_frames, 1);
        assert!(presenter.last_shm_bytes.iter().any(|&b| b != 0));
        let notice = renderer
            .fallback_notice()
            .expect("fallback notice must be populated");
        assert!(!notice.trim().is_empty());

        // Subsequent frames stay latched on 2D SHM without retrying failed EGL init every tick
        renderer
            .present_frame(&scene, geom, &mut presenter)
            .expect("second 2D fallback frame");
        assert_eq!(presenter.shm_frames, 2);
        #[cfg(feature = "renderer-3d")]
        assert_eq!(presenter.egl_attempts, 1);

        // Switching explicitly to 2D clears the fallback notice
        assert!(renderer.set_desired_mode(RenderMode::TwoD));
        assert_eq!(renderer.active_mode(), RenderMode::TwoD);
        assert_eq!(renderer.fallback_notice(), None);
    }

    #[cfg(feature = "renderer-3d")]
    #[test]
    fn nonexistent_dlopen_library_triggers_clean_silent_fallback_to_skia_2d_without_panic() {
        let mut renderer = HybridPetRenderer::with_egl_lib_candidates(
            RenderMode::ThreeD,
            &["libkurocat_nonexistent_egl.so.99"],
            &["libkurocat_nonexistent_wlegl.so.99"],
        );
        let mut presenter = FakeFallbackPresenter::new(true);
        let scene = RenderScene::main(PetState::new("ragdoll"));
        let geom = PresentGeometry::from_physical(PresentSurfaceId(42), 315, 330, 1.0);

        renderer
            .present_frame(&scene, geom, &mut presenter)
            .expect("missing libEGL must fall back cleanly to 2D SHM");

        assert_eq!(presenter.egl_attempts, 1);
        assert_eq!(presenter.shm_frames, 1);
        assert_eq!(renderer.active_mode(), RenderMode::TwoD);
        let notice = renderer
            .fallback_notice()
            .expect("missing libEGL must populate fallback notice");
        assert!(
            notice.contains("libkurocat_nonexistent_egl.so.99"),
            "expected notice to mention missing library, got: {notice}"
        );
    }
}
