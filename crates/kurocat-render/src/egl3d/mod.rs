//! Direct `glow` (OpenGL ES 3.0) + dynamic `dlopen` `wayland-egl` 3D renderer (ADR 0007, ADR 0010).
//!
//! Renders the procedural ~6.9k-vertex 3D pear-shaped chubby mochi cat directly onto a transparent
//! `wl_egl_window` (`EGL_ALPHA_SIZE=8`, `eglSwapInterval(0)`) via an offscreen `4x -> 2x -> 1x`
//! MSAA Renderbuffer FBO resolved with `glBlitFramebuffer`, compositing 2D text/IME UI through
//! an on-demand premultiplied **Overlay Quad** only when active.

pub mod cat_mesh;
pub mod dlopen;
pub mod glb_gpu;
pub mod glb_loader;
pub mod mesh;
pub mod shaders;
pub mod wardrobe_mesh;

use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::ffi::{c_int, c_void};

use glow::HasContext;

pub use cat_mesh::{cat_anchors_for_scene, cat_anchors_from_pose, CatAnchors3d};
pub use dlopen::{DynamicEglLibs, EglError, DEFAULT_EGL_SONAMES, DEFAULT_WAYLAND_EGL_SONAMES};
pub use glb_loader::{
    evaluate_glb_slot_model_matrix, load_rigid_glb_for_slot, slot_target_extent, DecodedGlbTexture,
    GlbAlphaMode, GlbLoadError, GlbPrimitiveDraw3d, LoadedGlbAccessory, GLB_VERTEX_FLOATS,
};
pub use wardrobe_mesh::{
    build_static_wardrobe_mesh_3d, evaluate_wardrobe_draws_3d, AccessoryMeshParts3d,
    HeadsetMeshParts3d, StaticWardrobeMesh3d, WardrobeDrawCall3d,
};

use cat_mesh::{
    build_static_cat_mesh_3d, evaluate_cat_frame_3d, update_dynamic_cat_mesh_3d, DynamicCatMesh3d,
    EvaluatedCatFrame3d, MeshRange, StaticCatMesh3d, StudioMaterial3d, CAT_VERTEX_FLOATS,
};
use dlopen::{
    EGLConfig, EGLContext, EGLDisplay, EGLSurface, EGLint, EGL_ALPHA_SIZE, EGL_BLUE_SIZE,
    EGL_CONTEXT_CLIENT_VERSION, EGL_DEPTH_SIZE, EGL_FALSE, EGL_GREEN_SIZE, EGL_NONE,
    EGL_NO_CONTEXT, EGL_NO_DISPLAY, EGL_NO_SURFACE, EGL_OPENGL_ES3_BIT, EGL_OPENGL_ES_API,
    EGL_RED_SIZE, EGL_RENDERABLE_TYPE, EGL_SURFACE_TYPE, EGL_WINDOW_BIT,
};
use glb_gpu::GlbGpuCache;
use mesh::{hex_rgb, mat4_identity, mat4_mul, msaa_sample_candidates, normal_mat3_from_mat4};
use shaders::{
    EYE_FRAG_SRC, EYE_VERT_SRC, FUR_FRAG_SRC, FUR_VERT_SRC, GLB_FRAG_SRC, GLB_VERT_SRC,
    OVERLAY_FRAG_SRC, OVERLAY_VERT_SRC, SOLID_FRAG_SRC, SOLID_VERT_SRC,
};

use crate::renderer::{PresentGeometry, PresentSurfaceId, RenderScene, WaylandEglHandles};

const GL_VERSION_ENUM: u32 = 0x1F02;

struct EglSharedContext {
    wl_display: *mut c_void,
    egl_display: EGLDisplay,
    egl_config: EGLConfig,
    egl_context: EGLContext,
    current_surface: Option<EGLSurface>,
}

struct FurProgramLocations {
    program: glow::Program,
    u_model_view: Option<glow::UniformLocation>,
    u_proj: Option<glow::UniformLocation>,
    u_normal_mat: Option<glow::UniformLocation>,
    u_bend: Option<glow::UniformLocation>,
    u_head_rot: Option<glow::UniformLocation>,
    u_torso_extra: Option<glow::UniformLocation>,
    u_fur: Option<glow::UniformLocation>,
    u_light: Option<glow::UniformLocation>,
    u_dark: Option<glow::UniformLocation>,
    u_patch_a: Option<glow::UniformLocation>,
    u_patch_b: Option<glow::UniformLocation>,
    u_point: Option<glow::UniformLocation>,
    u_inner: Option<glow::UniformLocation>,
    u_paw_color: Option<glow::UniformLocation>,
    u_ear_outer: Option<glow::UniformLocation>,
    u_tail_tip: Option<glow::UniformLocation>,
    u_flags_a: Option<glow::UniformLocation>,
    u_flags_b: Option<glow::UniformLocation>,
    u_flags_c: Option<glow::UniformLocation>,
    u_plush: Option<glow::UniformLocation>,
    u_opacity: Option<glow::UniformLocation>,
}

struct EyeProgramLocations {
    program: glow::Program,
    u_mvp: Option<glow::UniformLocation>,
    u_mode: Option<glow::UniformLocation>,
    u_side: Option<glow::UniformLocation>,
    u_eye_top: Option<glow::UniformLocation>,
    u_eye_bottom: Option<glow::UniformLocation>,
    u_pupil_col: Option<glow::UniformLocation>,
    u_lid_col: Option<glow::UniformLocation>,
    u_pupil_center: Option<glow::UniformLocation>,
    u_pupil_rad: Option<glow::UniformLocation>,
    u_style: Option<glow::UniformLocation>,
    u_expr_a: Option<glow::UniformLocation>,
    u_expr_b: Option<glow::UniformLocation>,
    u_blush_alpha: Option<glow::UniformLocation>,
    u_opacity: Option<glow::UniformLocation>,
}

struct SolidProgramLocations {
    program: glow::Program,
    u_model_view: Option<glow::UniformLocation>,
    u_proj: Option<glow::UniformLocation>,
    u_normal_mat: Option<glow::UniformLocation>,
    u_base_rgb: Option<glow::UniformLocation>,
    u_rim_rgb: Option<glow::UniformLocation>,
    u_mat_params: Option<glow::UniformLocation>,
    u_opacity: Option<glow::UniformLocation>,
    u_alpha: Option<glow::UniformLocation>,
}

struct GlPipelineState {
    gl: glow::Context,
    fur: FurProgramLocations,
    eye: EyeProgramLocations,
    solid: SolidProgramLocations,

    static_vao: glow::VertexArray,
    static_vbo: glow::Buffer,
    static_ibo: glow::Buffer,
    static_mesh: StaticCatMesh3d,

    wardrobe_vao: glow::VertexArray,
    wardrobe_vbo: glow::Buffer,
    wardrobe_ibo: glow::Buffer,
    wardrobe_mesh: StaticWardrobeMesh3d,
    wardrobe_draws_scratch: Vec<WardrobeDrawCall3d>,
    glb_cache: GlbGpuCache,

    dynamic_vao: glow::VertexArray,
    dynamic_vbo: glow::Buffer,
    dynamic_ibo: glow::Buffer,
    dynamic_vbo_cap_bytes: usize,
    dynamic_ibo_cap_bytes: usize,
    dynamic_scratch: DynamicCatMesh3d,

    overlay_program: glow::Program,
    u_overlay_tex: Option<glow::UniformLocation>,
    overlay_vao: glow::VertexArray,
    overlay_tex: glow::Texture,
    overlay_tex_size: (i32, i32),
}

struct SurfaceMsaaTarget {
    fbo: glow::Framebuffer,
    color_rbo: glow::Renderbuffer,
    depth_rbo: glow::Renderbuffer,
    samples: i32,
    width: i32,
    height: i32,
}

struct SurfaceEglState {
    wl_surface: *mut c_void,
    wl_egl_window: *mut c_void,
    egl_surface: EGLSurface,
    width: i32,
    height: i32,
    msaa: Option<SurfaceMsaaTarget>,
}

/// Direct Wayland `wayland-egl` + `glow` OpenGL ES 3.0 3D backend (ADR 0007, ADR 0010).
pub struct Egl3dRenderer {
    egl_candidates: Vec<String>,
    wl_egl_candidates: Vec<String>,
    libs: Option<DynamicEglLibs>,
    shared: Option<EglSharedContext>,
    pipeline: Option<GlPipelineState>,
    surfaces: HashMap<PresentSurfaceId, SurfaceEglState>,
}

impl core::fmt::Debug for Egl3dRenderer {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Egl3dRenderer")
            .field("libs_loaded", &self.libs.is_some())
            .field("context_ready", &self.shared.is_some())
            .field("pipeline_ready", &self.pipeline.is_some())
            .field("mapped_surfaces", &self.surfaces.len())
            .finish()
    }
}

impl Default for Egl3dRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl Egl3dRenderer {
    /// Construct a new lazily initialized `Egl3dRenderer` using standard system `libEGL.so.1`
    /// and `libwayland-egl.so.1` SONAMEs.
    pub fn new() -> Self {
        Self::with_lib_candidates(DEFAULT_EGL_SONAMES, DEFAULT_WAYLAND_EGL_SONAMES)
    }

    /// Construct a lazily initialized `Egl3dRenderer` with custom dynamic library candidate names
    /// (used by headless unit tests to verify missing-library error handling and 2D fallback).
    pub fn with_lib_candidates(egl_candidates: &[&str], wl_egl_candidates: &[&str]) -> Self {
        Self {
            egl_candidates: egl_candidates.iter().map(|s| (*s).to_string()).collect(),
            wl_egl_candidates: wl_egl_candidates.iter().map(|s| (*s).to_string()).collect(),
            libs: None,
            shared: None,
            pipeline: None,
            surfaces: HashMap::new(),
        }
    }

    /// Active MSAA sample count (`4`, `2`, or `1`) on `surface_id`, if currently initialized.
    pub fn surface_msaa_samples(&self, surface_id: PresentSurfaceId) -> Option<i32> {
        self.surfaces
            .get(&surface_id)
            .and_then(|s| s.msaa.as_ref())
            .map(|m| m.samples)
    }

    /// Render `scene` (and optional premultiplied RGBA8 `overlay_rgba`) onto `handles` and execute
    /// `eglSwapBuffers` as the single atomic Wayland surface commit.
    pub fn present_on_wayland(
        &mut self,
        handles: WaylandEglHandles,
        geometry: PresentGeometry,
        scene: &RenderScene,
        overlay_rgba: Option<&[u8]>,
    ) -> Result<(), EglError> {
        if handles.wl_display.is_null() || handles.wl_surface.is_null() {
            return Err(EglError::GlesInit(
                "received null wl_display or wl_surface handle".to_string(),
            ));
        }

        let pw = (geometry.physical_width.min(i32::MAX as u32)) as i32;
        let ph = (geometry.physical_height.min(i32::MAX as u32)) as i32;
        if pw <= 0 || ph <= 0 {
            return Ok(());
        }

        if self
            .shared
            .as_ref()
            .is_some_and(|ctx| ctx.wl_display != handles.wl_display)
        {
            self.teardown_all_egl();
        }

        if self
            .surfaces
            .get(&handles.surface_id)
            .is_some_and(|s| s.wl_surface != handles.wl_surface)
        {
            self.release_surface(handles.surface_id);
        }

        self.ensure_libs_and_context(handles.wl_display)?;
        self.ensure_window_surface_current(handles, pw, ph)?;
        self.ensure_gl_pipeline()?;
        self.ensure_surface_msaa(handles.surface_id, pw, ph)?;

        self.draw_and_swap(handles.surface_id, pw, ph, geometry, scene, overlay_rgba)
    }

    /// Deterministically destroy all GL/EGL/`wl_egl_window` resources associated with `surface_id`
    /// strictly before the caller drops the underlying Wayland `WlSurface` (ADR 0007).
    pub fn release_surface(&mut self, surface_id: PresentSurfaceId) {
        let Some(mut surf) = self.surfaces.remove(&surface_id) else {
            return;
        };

        let (Some(libs), Some(shared)) = (self.libs.as_ref(), self.shared.as_mut()) else {
            return;
        };

        // 1. Delete per-surface GL MSAA FBO & Renderbuffers while a context is current and `wl_surface` is still alive.
        if let (Some(msaa), Some(pipeline)) = (surf.msaa.take(), self.pipeline.as_ref()) {
            let can_delete = if shared.current_surface == Some(surf.egl_surface) {
                true
            } else {
                // SAFETY: `shared.egl_display`, `surf.egl_surface`, and `shared.egl_context` are live
                // handles and ADR 0007 guarantees `wl_surface` has not been destroyed yet.
                let ok = unsafe {
                    (libs.egl_make_current)(
                        shared.egl_display,
                        surf.egl_surface,
                        surf.egl_surface,
                        shared.egl_context,
                    ) != EGL_FALSE
                };
                if ok {
                    shared.current_surface = Some(surf.egl_surface);
                }
                ok
            };
            if can_delete {
                destroy_msaa_target(&pipeline.gl, msaa);
            }
        }

        // 2. Unbind context BEFORE `eglDestroySurface` so drivers never defer surface release past `wl_surface` drop.
        if shared.current_surface == Some(surf.egl_surface) {
            // SAFETY: Unbinding `EGL_NO_SURFACE` / `EGL_NO_CONTEXT` on a valid `egl_display` is always safe.
            unsafe {
                let _ = (libs.egl_make_current)(
                    shared.egl_display,
                    EGL_NO_SURFACE,
                    EGL_NO_SURFACE,
                    EGL_NO_CONTEXT,
                );
            }
            shared.current_surface = None;
        }

        // 3. Destroy `EGLSurface` strictly before `wl_egl_window_destroy`.
        if surf.egl_surface != EGL_NO_SURFACE {
            // SAFETY: `surf.egl_surface` is unbound and belongs to `shared.egl_display`.
            unsafe {
                let _ = (libs.egl_destroy_surface)(shared.egl_display, surf.egl_surface);
            }
        }

        // 4. Destroy `wl_egl_window` strictly before caller drops `WlSurface`.
        if !surf.wl_egl_window.is_null() {
            // SAFETY: `surf.wl_egl_window` was created by `wl_egl_window_create` and its `EGLSurface` is destroyed.
            unsafe {
                (libs.wl_egl_window_destroy)(surf.wl_egl_window);
            }
        }
    }

    fn ensure_libs_and_context(&mut self, wl_display: *mut c_void) -> Result<(), EglError> {
        if self.libs.is_none() {
            let egl_refs: Vec<&str> = self.egl_candidates.iter().map(String::as_str).collect();
            let wl_refs: Vec<&str> = self.wl_egl_candidates.iter().map(String::as_str).collect();
            self.libs = Some(DynamicEglLibs::open_paths(&egl_refs, &wl_refs)?);
        }

        if self.shared.is_some() {
            return Ok(());
        }

        let libs = self.libs.as_ref().expect("DynamicEglLibs just initialized");

        // SAFETY: `wl_display` was validated non-null by `present_on_wayland` and comes from live `wayland-client`.
        let egl_display = unsafe { libs.get_wayland_display(wl_display) };
        if egl_display == EGL_NO_DISPLAY {
            return Err(EglError::EglCall {
                step: "eglGetPlatformDisplay/eglGetDisplay",
                egl_error: libs.last_error(),
                detail: "returned EGL_NO_DISPLAY for Wayland display".to_string(),
            });
        }

        let mut major: EGLint = 0;
        let mut minor: EGLint = 0;
        // SAFETY: `egl_display` is non-null and `major`/`minor` point to stack `EGLint`s.
        let init_ok = unsafe { (libs.egl_initialize)(egl_display, &mut major, &mut minor) };
        if init_ok == EGL_FALSE {
            return Err(EglError::EglCall {
                step: "eglInitialize",
                egl_error: libs.last_error(),
                detail: "failed initializing Wayland EGLDisplay".to_string(),
            });
        }

        let init_rest = (|| -> Result<(EGLConfig, EGLContext), EglError> {
            // SAFETY: `eglBindAPI` sets thread-local client API to OpenGL ES.
            if unsafe { (libs.egl_bind_api)(EGL_OPENGL_ES_API) } == EGL_FALSE {
                return Err(EglError::EglCall {
                    step: "eglBindAPI(EGL_OPENGL_ES_API)",
                    egl_error: libs.last_error(),
                    detail: "driver does not support OpenGL ES API".to_string(),
                });
            }

            let egl_config = choose_rgba8_es3_config(libs, egl_display, EGL_WINDOW_BIT)?;

            let ctx_attribs: [EGLint; 3] = [EGL_CONTEXT_CLIENT_VERSION, 3, EGL_NONE];
            // SAFETY: `egl_display` and `egl_config` are valid and `ctx_attribs` is `EGL_NONE`-terminated.
            let egl_context = unsafe {
                (libs.egl_create_context)(
                    egl_display,
                    egl_config,
                    EGL_NO_CONTEXT,
                    ctx_attribs.as_ptr(),
                )
            };
            if egl_context == EGL_NO_CONTEXT {
                return Err(EglError::EglCall {
                    step: "eglCreateContext(GLES 3.0)",
                    egl_error: libs.last_error(),
                    detail: "driver could not create an OpenGL ES 3.0 context".to_string(),
                });
            }

            Ok((egl_config, egl_context))
        })();

        match init_rest {
            Ok((egl_config, egl_context)) => {
                tracing::debug!(
                    "initialized Wayland EGL {}.{} ({}, {})",
                    major,
                    minor,
                    libs.loaded_egl_name(),
                    libs.loaded_wayland_egl_name()
                );
                self.shared = Some(EglSharedContext {
                    wl_display,
                    egl_display,
                    egl_config,
                    egl_context,
                    current_surface: None,
                });
                Ok(())
            }
            Err(err) => {
                // SAFETY: `egl_display` was initialized above; terminate cleanly on partial init error.
                unsafe {
                    let _ = (libs.egl_terminate)(egl_display);
                }
                Err(err)
            }
        }
    }

    fn ensure_window_surface_current(
        &mut self,
        handles: WaylandEglHandles,
        pw: i32,
        ph: i32,
    ) -> Result<(), EglError> {
        let libs = self.libs.as_ref().expect("libs loaded");
        let shared = self.shared.as_mut().expect("shared context initialized");

        match self.surfaces.entry(handles.surface_id) {
            Entry::Vacant(vacant) => {
                // SAFETY: `handles.wl_surface` is a live Wayland `wl_surface *` proxy pointer and `pw, ph > 0`.
                let wl_egl_window = unsafe {
                    (libs.wl_egl_window_create)(handles.wl_surface, pw as c_int, ph as c_int)
                };
                if wl_egl_window.is_null() {
                    return Err(EglError::GlesInit(
                        "wl_egl_window_create returned NULL".to_string(),
                    ));
                }

                // SAFETY: `wl_egl_window` is a valid `EGLNativeWindowType` for the Wayland platform.
                let egl_surface = unsafe {
                    (libs.egl_create_window_surface)(
                        shared.egl_display,
                        shared.egl_config,
                        wl_egl_window,
                        core::ptr::null(),
                    )
                };
                if egl_surface == EGL_NO_SURFACE {
                    let code = libs.last_error();
                    // SAFETY: `wl_egl_window` was just created and has no attached `EGLSurface`.
                    unsafe {
                        (libs.wl_egl_window_destroy)(wl_egl_window);
                    }
                    return Err(EglError::EglCall {
                        step: "eglCreateWindowSurface",
                        egl_error: code,
                        detail: "failed creating Wayland EGLSurface".to_string(),
                    });
                }

                // SAFETY: `shared.egl_display`, `egl_surface`, and `shared.egl_context` are valid live handles.
                let current_ok = unsafe {
                    (libs.egl_make_current)(
                        shared.egl_display,
                        egl_surface,
                        egl_surface,
                        shared.egl_context,
                    )
                };
                if current_ok == EGL_FALSE {
                    let code = libs.last_error();
                    // SAFETY: Clean up newly created `egl_surface` and `wl_egl_window` on bind failure.
                    unsafe {
                        let _ = (libs.egl_destroy_surface)(shared.egl_display, egl_surface);
                        (libs.wl_egl_window_destroy)(wl_egl_window);
                    }
                    return Err(EglError::EglCall {
                        step: "eglMakeCurrent",
                        egl_error: code,
                        detail: "failed making Wayland EGLSurface current".to_string(),
                    });
                }
                shared.current_surface = Some(egl_surface);

                // Non-blocking swap: WaylandShell paces frames via `wl_surface.frame` callbacks!
                // SAFETY: Valid current `egl_display` + `egl_surface`.
                unsafe {
                    let _ = (libs.egl_swap_interval)(shared.egl_display, 0);
                }

                vacant.insert(SurfaceEglState {
                    wl_surface: handles.wl_surface,
                    wl_egl_window,
                    egl_surface,
                    width: pw,
                    height: ph,
                    msaa: None,
                });
                Ok(())
            }
            Entry::Occupied(mut occupied) => {
                let surf = occupied.get_mut();
                if surf.width != pw || surf.height != ph {
                    // SAFETY: `surf.wl_egl_window` is live and `pw, ph > 0`.
                    unsafe {
                        (libs.wl_egl_window_resize)(
                            surf.wl_egl_window,
                            pw as c_int,
                            ph as c_int,
                            0,
                            0,
                        );
                    }
                    surf.width = pw;
                    surf.height = ph;
                }

                if shared.current_surface != Some(surf.egl_surface) {
                    // SAFETY: `shared.egl_display`, `surf.egl_surface`, and `shared.egl_context` are live handles.
                    let ok = unsafe {
                        (libs.egl_make_current)(
                            shared.egl_display,
                            surf.egl_surface,
                            surf.egl_surface,
                            shared.egl_context,
                        )
                    };
                    if ok == EGL_FALSE {
                        return Err(EglError::EglCall {
                            step: "eglMakeCurrent",
                            egl_error: libs.last_error(),
                            detail: "failed switching active Wayland EGLSurface".to_string(),
                        });
                    }
                    shared.current_surface = Some(surf.egl_surface);
                }

                Ok(())
            }
        }
    }

    fn ensure_gl_pipeline(&mut self) -> Result<(), EglError> {
        if self.pipeline.is_some() {
            return Ok(());
        }
        let libs = self.libs.as_ref().expect("libs loaded");
        self.pipeline = Some(init_gl_pipeline_from_libs(libs)?);
        Ok(())
    }

    fn ensure_surface_msaa(
        &mut self,
        surface_id: PresentSurfaceId,
        pw: i32,
        ph: i32,
    ) -> Result<(), EglError> {
        let pipeline = self.pipeline.as_ref().expect("pipeline initialized");
        let surf = self
            .surfaces
            .get_mut(&surface_id)
            .expect("surface initialized");

        if surf
            .msaa
            .as_ref()
            .is_some_and(|m| m.width == pw && m.height == ph)
        {
            return Ok(());
        }

        if let Some(old_msaa) = surf.msaa.take() {
            destroy_msaa_target(&pipeline.gl, old_msaa);
        }

        surf.msaa = Some(create_msaa_target(&pipeline.gl, pw, ph)?);
        Ok(())
    }

    fn draw_and_swap(
        &mut self,
        surface_id: PresentSurfaceId,
        pw: i32,
        ph: i32,
        geometry: PresentGeometry,
        scene: &RenderScene,
        overlay_rgba: Option<&[u8]>,
    ) -> Result<(), EglError> {
        let libs = self.libs.as_ref().expect("libs loaded");
        let shared = self.shared.as_ref().expect("shared context ready");
        let pipeline = self.pipeline.as_mut().expect("pipeline ready");
        let surf = self.surfaces.get(&surface_id).expect("surface ready");
        let msaa = surf.msaa.as_ref().expect("MSAA target ready");

        let aspect = if geometry.logical_width > 0 && geometry.logical_height > 0 {
            (geometry.logical_width as f32) / (geometry.logical_height as f32)
        } else {
            (pw as f32) / (ph as f32)
        };

        // 1. Render procedural 3D chubby mochi cat + desk into offscreen MSAA FBO
        draw_3d_scene_into_fbo(pipeline, Some(msaa.fbo), pw, ph, aspect, scene);

        // SAFETY: Current GLES 3.0 context and validated FBO/VAO/program handles are bound.
        unsafe {
            let gl = &pipeline.gl;

            // 2. Resolve MSAA color renderbuffer onto the transparent default EGL framebuffer 0
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(msaa.fbo));
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, None);
            gl.blit_framebuffer(
                0,
                0,
                pw,
                ph,
                0,
                0,
                pw,
                ph,
                glow::COLOR_BUFFER_BIT,
                glow::NEAREST,
            );
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);

            // 3. On-demand premultiplied Overlay Quad (0% upload/draw cost when `overlay_rgba` is `None`)
            let expected_bytes = (pw as usize).saturating_mul(ph as usize).saturating_mul(4);
            if let Some(rgba) = overlay_rgba.filter(|buf| buf.len() == expected_bytes) {
                gl.disable(glow::DEPTH_TEST);
                gl.depth_mask(false);
                gl.enable(glow::BLEND);
                gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);

                gl.active_texture(glow::TEXTURE0);
                gl.bind_texture(glow::TEXTURE_2D, Some(pipeline.overlay_tex));
                gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);

                if pipeline.overlay_tex_size != (pw, ph) {
                    gl.tex_image_2d(
                        glow::TEXTURE_2D,
                        0,
                        glow::RGBA8 as i32,
                        pw,
                        ph,
                        0,
                        glow::RGBA,
                        glow::UNSIGNED_BYTE,
                        glow::PixelUnpackData::Slice(Some(rgba)),
                    );
                    pipeline.overlay_tex_size = (pw, ph);
                } else {
                    gl.tex_sub_image_2d(
                        glow::TEXTURE_2D,
                        0,
                        0,
                        0,
                        pw,
                        ph,
                        glow::RGBA,
                        glow::UNSIGNED_BYTE,
                        glow::PixelUnpackData::Slice(Some(rgba)),
                    );
                }

                gl.use_program(Some(pipeline.overlay_program));
                gl.uniform_1_i32(pipeline.u_overlay_tex.as_ref(), 0);
                gl.bind_vertex_array(Some(pipeline.overlay_vao));
                gl.draw_arrays(glow::TRIANGLES, 0, 3);
                gl.bind_vertex_array(None);
                gl.bind_texture(glow::TEXTURE_2D, None);
                gl.disable(glow::BLEND);
                gl.depth_mask(true);
            }

            gl.use_program(None);
        }

        // 4. Single atomic Wayland commit via `eglSwapBuffers` (NO extra `wl_surface.commit()`!)
        // SAFETY: `shared.egl_display` and `surf.egl_surface` are valid and current.
        let swapped =
            unsafe { (libs.egl_swap_buffers)(shared.egl_display, surf.egl_surface) != EGL_FALSE };
        if !swapped {
            return Err(EglError::EglCall {
                step: "eglSwapBuffers",
                egl_error: libs.last_error(),
                detail: "Wayland EGL buffer swap failed".to_string(),
            });
        }

        Ok(())
    }

    fn teardown_all_egl(&mut self) {
        let ids: Vec<PresentSurfaceId> = self.surfaces.keys().copied().collect();
        for id in ids {
            self.release_surface(id);
        }

        if let (Some(libs), Some(shared)) = (self.libs.as_ref(), self.shared.take()) {
            if let Some(pipeline) = self.pipeline.take() {
                // SAFETY: `shared.egl_display` and `shared.egl_context` are live handles.
                let surfaceless_ok = unsafe {
                    (libs.egl_make_current)(
                        shared.egl_display,
                        EGL_NO_SURFACE,
                        EGL_NO_SURFACE,
                        shared.egl_context,
                    ) != EGL_FALSE
                };
                if surfaceless_ok {
                    destroy_gl_pipeline(pipeline);
                }
            }

            // SAFETY: Unbind, destroy context, and terminate display in strict reverse initialization order.
            unsafe {
                let _ = (libs.egl_make_current)(
                    shared.egl_display,
                    EGL_NO_SURFACE,
                    EGL_NO_SURFACE,
                    EGL_NO_CONTEXT,
                );
                if shared.egl_context != EGL_NO_CONTEXT {
                    let _ = (libs.egl_destroy_context)(shared.egl_display, shared.egl_context);
                }
                if shared.egl_display != EGL_NO_DISPLAY {
                    let _ = (libs.egl_terminate)(shared.egl_display);
                }
            }
        } else {
            self.pipeline = None;
        }
    }
}

impl Drop for Egl3dRenderer {
    fn drop(&mut self) {
        self.teardown_all_egl();
    }
}

fn init_gl_pipeline_from_libs(libs: &DynamicEglLibs) -> Result<GlPipelineState, EglError> {
    let raw_get_string = libs.get_gl_proc_address(c"glGetString");
    if raw_get_string.is_null() {
        return Err(EglError::GlesInit(
            "eglGetProcAddress(\"glGetString\") returned NULL".to_string(),
        ));
    }
    // SAFETY: `raw_get_string` is the active GLES `glGetString` function pointer and an EGLContext is current.
    let version_ptr = unsafe {
        let gl_get_string: unsafe extern "C" fn(u32) -> *const u8 =
            core::mem::transmute(raw_get_string);
        gl_get_string(GL_VERSION_ENUM)
    };
    if version_ptr.is_null() {
        return Err(EglError::GlesInit(
            "glGetString(GL_VERSION) returned NULL".to_string(),
        ));
    }

    // SAFETY: Current GLES context is bound and `glGetString(GL_VERSION)` was verified non-null.
    let gl =
        unsafe { glow::Context::from_loader_function_cstr(|name| libs.get_gl_proc_address(name)) };

    if gl.version().major < 3 {
        return Err(EglError::GlesInit(format!(
            "OpenGL ES 3.0+ required, driver reported {}.{}",
            gl.version().major,
            gl.version().minor
        )));
    }

    let fur_prog = compile_program(&gl, FUR_VERT_SRC, FUR_FRAG_SRC, "cat_fur_3d")?;
    let eye_prog = match compile_program(&gl, EYE_VERT_SRC, EYE_FRAG_SRC, "cat_eye_3d") {
        Ok(p) => p,
        Err(err) => {
            // SAFETY: `fur_prog` was created on `gl`.
            unsafe {
                gl.delete_program(fur_prog);
            }
            return Err(err);
        }
    };
    let solid_prog = match compile_program(&gl, SOLID_VERT_SRC, SOLID_FRAG_SRC, "cat_solid_3d") {
        Ok(p) => p,
        Err(err) => {
            // SAFETY: Previously compiled programs belong to `gl`.
            unsafe {
                gl.delete_program(eye_prog);
                gl.delete_program(fur_prog);
            }
            return Err(err);
        }
    };
    let overlay_program =
        match compile_program(&gl, OVERLAY_VERT_SRC, OVERLAY_FRAG_SRC, "overlay_quad") {
            Ok(p) => p,
            Err(err) => {
                // SAFETY: Previously compiled programs belong to `gl`.
                unsafe {
                    gl.delete_program(solid_prog);
                    gl.delete_program(eye_prog);
                    gl.delete_program(fur_prog);
                }
                return Err(err);
            }
        };
    let glb_program = match compile_program(&gl, GLB_VERT_SRC, GLB_FRAG_SRC, "wardrobe_glb_3d") {
        Ok(p) => p,
        Err(err) => {
            // SAFETY: Previously compiled programs belong to `gl`.
            unsafe {
                gl.delete_program(overlay_program);
                gl.delete_program(solid_prog);
                gl.delete_program(eye_prog);
                gl.delete_program(fur_prog);
            }
            return Err(err);
        }
    };

    let static_mesh = build_static_cat_mesh_3d();
    let wardrobe_mesh = build_static_wardrobe_mesh_3d();
    let dynamic_scratch = DynamicCatMesh3d::with_capacity();
    let init_dyn_vbo_bytes = 1_400 * CAT_VERTEX_FLOATS * core::mem::size_of::<f32>();
    let init_dyn_ibo_bytes = 8_400 * core::mem::size_of::<u16>();

    // SAFETY: All buffer, VAO, uniform, and texture calls execute on the newly verified GLES 3.0 context.
    let res = unsafe {
        (|| -> Result<GlPipelineState, String> {
            let static_vao = gl.create_vertex_array()?;
            let static_vbo = gl.create_buffer()?;
            let static_ibo = gl.create_buffer()?;

            let wardrobe_vao = gl.create_vertex_array()?;
            let wardrobe_vbo = gl.create_buffer()?;
            let wardrobe_ibo = gl.create_buffer()?;

            let dynamic_vao = gl.create_vertex_array()?;
            let dynamic_vbo = gl.create_buffer()?;
            let dynamic_ibo = gl.create_buffer()?;

            let overlay_vao = gl.create_vertex_array()?;
            let overlay_tex = gl.create_texture()?;

            // Static VAO upload & vertex attribute layout
            gl.bind_vertex_array(Some(static_vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(static_vbo));
            let vert_bytes = core::slice::from_raw_parts(
                static_mesh.vertices.as_ptr().cast::<u8>(),
                static_mesh.vertices.len() * core::mem::size_of::<f32>(),
            );
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, vert_bytes, glow::STATIC_DRAW);

            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(static_ibo));
            let idx_bytes = core::slice::from_raw_parts(
                static_mesh.indices.as_ptr().cast::<u8>(),
                static_mesh.indices.len() * core::mem::size_of::<u16>(),
            );
            gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, idx_bytes, glow::STATIC_DRAW);
            configure_cat_vertex_attribs(&gl);
            gl.bind_vertex_array(None);

            // Static Wardrobe 3D accessories VAO upload & matching vertex attribute layout
            gl.bind_vertex_array(Some(wardrobe_vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(wardrobe_vbo));
            let w_vert_bytes = core::slice::from_raw_parts(
                wardrobe_mesh.vertices.as_ptr().cast::<u8>(),
                wardrobe_mesh.vertices.len() * core::mem::size_of::<f32>(),
            );
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, w_vert_bytes, glow::STATIC_DRAW);

            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(wardrobe_ibo));
            let w_idx_bytes = core::slice::from_raw_parts(
                wardrobe_mesh.indices.as_ptr().cast::<u8>(),
                wardrobe_mesh.indices.len() * core::mem::size_of::<u16>(),
            );
            gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, w_idx_bytes, glow::STATIC_DRAW);
            configure_cat_vertex_attribs(&gl);
            gl.bind_vertex_array(None);

            // Dynamic curved-tube VAO allocation & matching vertex attribute layout
            gl.bind_vertex_array(Some(dynamic_vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(dynamic_vbo));
            gl.buffer_data_size(
                glow::ARRAY_BUFFER,
                init_dyn_vbo_bytes as i32,
                glow::DYNAMIC_DRAW,
            );
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(dynamic_ibo));
            gl.buffer_data_size(
                glow::ELEMENT_ARRAY_BUFFER,
                init_dyn_ibo_bytes as i32,
                glow::DYNAMIC_DRAW,
            );
            configure_cat_vertex_attribs(&gl);
            gl.bind_vertex_array(None);

            gl.bind_texture(glow::TEXTURE_2D, Some(overlay_tex));
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MIN_FILTER,
                glow::NEAREST as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MAG_FILTER,
                glow::NEAREST as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_WRAP_S,
                glow::CLAMP_TO_EDGE as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_WRAP_T,
                glow::CLAMP_TO_EDGE as i32,
            );
            gl.bind_texture(glow::TEXTURE_2D, None);

            let fur = FurProgramLocations {
                program: fur_prog,
                u_model_view: gl.get_uniform_location(fur_prog, "u_model_view"),
                u_proj: gl.get_uniform_location(fur_prog, "u_proj"),
                u_normal_mat: gl.get_uniform_location(fur_prog, "u_normal_mat"),
                u_bend: gl.get_uniform_location(fur_prog, "u_bend"),
                u_head_rot: gl.get_uniform_location(fur_prog, "u_head_rot"),
                u_torso_extra: gl.get_uniform_location(fur_prog, "u_torso_extra"),
                u_fur: gl.get_uniform_location(fur_prog, "u_fur"),
                u_light: gl.get_uniform_location(fur_prog, "u_light"),
                u_dark: gl.get_uniform_location(fur_prog, "u_dark"),
                u_patch_a: gl.get_uniform_location(fur_prog, "u_patch_a"),
                u_patch_b: gl.get_uniform_location(fur_prog, "u_patch_b"),
                u_point: gl.get_uniform_location(fur_prog, "u_point"),
                u_inner: gl.get_uniform_location(fur_prog, "u_inner"),
                u_paw_color: gl.get_uniform_location(fur_prog, "u_paw_color"),
                u_ear_outer: gl.get_uniform_location(fur_prog, "u_ear_outer"),
                u_tail_tip: gl.get_uniform_location(fur_prog, "u_tail_tip"),
                u_flags_a: gl.get_uniform_location(fur_prog, "u_flags_a"),
                u_flags_b: gl.get_uniform_location(fur_prog, "u_flags_b"),
                u_flags_c: gl.get_uniform_location(fur_prog, "u_flags_c"),
                u_plush: gl.get_uniform_location(fur_prog, "u_plush"),
                u_opacity: gl.get_uniform_location(fur_prog, "u_opacity"),
            };

            let eye = EyeProgramLocations {
                program: eye_prog,
                u_mvp: gl.get_uniform_location(eye_prog, "u_mvp"),
                u_mode: gl.get_uniform_location(eye_prog, "u_mode"),
                u_side: gl.get_uniform_location(eye_prog, "u_side"),
                u_eye_top: gl.get_uniform_location(eye_prog, "u_eye_top"),
                u_eye_bottom: gl.get_uniform_location(eye_prog, "u_eye_bottom"),
                u_pupil_col: gl.get_uniform_location(eye_prog, "u_pupil_col"),
                u_lid_col: gl.get_uniform_location(eye_prog, "u_lid_col"),
                u_pupil_center: gl.get_uniform_location(eye_prog, "u_pupil_center"),
                u_pupil_rad: gl.get_uniform_location(eye_prog, "u_pupil_rad"),
                u_style: gl.get_uniform_location(eye_prog, "u_style"),
                u_expr_a: gl.get_uniform_location(eye_prog, "u_expr_a"),
                u_expr_b: gl.get_uniform_location(eye_prog, "u_expr_b"),
                u_blush_alpha: gl.get_uniform_location(eye_prog, "u_blush_alpha"),
                u_opacity: gl.get_uniform_location(eye_prog, "u_opacity"),
            };

            let solid = SolidProgramLocations {
                program: solid_prog,
                u_model_view: gl.get_uniform_location(solid_prog, "u_model_view"),
                u_proj: gl.get_uniform_location(solid_prog, "u_proj"),
                u_normal_mat: gl.get_uniform_location(solid_prog, "u_normal_mat"),
                u_base_rgb: gl.get_uniform_location(solid_prog, "u_base_rgb"),
                u_rim_rgb: gl.get_uniform_location(solid_prog, "u_rim_rgb"),
                u_mat_params: gl.get_uniform_location(solid_prog, "u_mat_params"),
                u_opacity: gl.get_uniform_location(solid_prog, "u_opacity"),
                u_alpha: gl.get_uniform_location(solid_prog, "u_alpha"),
            };

            let u_overlay_tex = gl.get_uniform_location(overlay_program, "u_overlay_tex");
            let glb_cache = GlbGpuCache::new(&gl, glb_program);

            Ok(GlPipelineState {
                gl,
                fur,
                eye,
                solid,
                static_vao,
                static_vbo,
                static_ibo,
                static_mesh,
                wardrobe_vao,
                wardrobe_vbo,
                wardrobe_ibo,
                wardrobe_mesh,
                wardrobe_draws_scratch: Vec::with_capacity(16),
                glb_cache,
                dynamic_vao,
                dynamic_vbo,
                dynamic_ibo,
                dynamic_vbo_cap_bytes: init_dyn_vbo_bytes,
                dynamic_ibo_cap_bytes: init_dyn_ibo_bytes,
                dynamic_scratch,
                overlay_program,
                u_overlay_tex,
                overlay_vao,
                overlay_tex,
                overlay_tex_size: (0, 0),
            })
        })()
    };

    res.map_err(EglError::GlesInit)
}

unsafe fn configure_cat_vertex_attribs(gl: &glow::Context) {
    let stride = (CAT_VERTEX_FLOATS * core::mem::size_of::<f32>()) as i32;
    let f_sz = core::mem::size_of::<f32>() as i32;
    // location 0: a_pos (vec3)
    gl.enable_vertex_attrib_array(0);
    gl.vertex_attrib_pointer_f32(0, 3, glow::FLOAT, false, stride, 0);
    // location 1: a_normal (vec3)
    gl.enable_vertex_attrib_array(1);
    gl.vertex_attrib_pointer_f32(1, 3, glow::FLOAT, false, stride, 3 * f_sz);
    // location 2: a_rest (vec3)
    gl.enable_vertex_attrib_array(2);
    gl.vertex_attrib_pointer_f32(2, 3, glow::FLOAT, false, stride, 6 * f_sz);
    // location 3: a_meta (vec2: along, part_id)
    gl.enable_vertex_attrib_array(3);
    gl.vertex_attrib_pointer_f32(3, 2, glow::FLOAT, false, stride, 9 * f_sz);
}

#[inline]
unsafe fn draw_mesh_range(gl: &glow::Context, range: MeshRange) {
    if range.index_count > 0 {
        let byte_offset = (range.first_index as usize) * core::mem::size_of::<u16>();
        gl.draw_elements(
            glow::TRIANGLES,
            range.index_count,
            glow::UNSIGNED_SHORT,
            byte_offset as i32,
        );
    }
}

#[inline]
unsafe fn set_fur_model(
    gl: &glow::Context,
    fur: &FurProgramLocations,
    view: [f32; 16],
    model: [f32; 16],
) {
    let mv = mat4_mul(view, model);
    let nrm = normal_mat3_from_mat4(mv);
    gl.uniform_matrix_4_f32_slice(fur.u_model_view.as_ref(), false, &mv);
    gl.uniform_matrix_3_f32_slice(fur.u_normal_mat.as_ref(), false, &nrm);
}

#[inline]
unsafe fn draw_solid_part(
    gl: &glow::Context,
    solid: &SolidProgramLocations,
    view: [f32; 16],
    model: [f32; 16],
    mat: StudioMaterial3d,
    alpha: f32,
    range: MeshRange,
) {
    let mv = mat4_mul(view, model);
    let nrm = normal_mat3_from_mat4(mv);
    gl.uniform_matrix_4_f32_slice(solid.u_model_view.as_ref(), false, &mv);
    gl.uniform_matrix_3_f32_slice(solid.u_normal_mat.as_ref(), false, &nrm);
    gl.uniform_3_f32_slice(solid.u_base_rgb.as_ref(), &mat.base_rgb);
    gl.uniform_3_f32_slice(solid.u_rim_rgb.as_ref(), &mat.rim_rgb);
    gl.uniform_3_f32_slice(solid.u_mat_params.as_ref(), &mat.params);
    gl.uniform_1_f32(solid.u_alpha.as_ref(), alpha);
    draw_mesh_range(gl, range);
}

unsafe fn draw_wardrobe_accessories(
    gl: &glow::Context,
    solid: &SolidProgramLocations,
    wardrobe_vao: glow::VertexArray,
    view: [f32; 16],
    draws: &[WardrobeDrawCall3d],
    translucent_pass: bool,
) {
    let has_matching = draws.iter().any(|d| (d.alpha < 0.999) == translucent_pass);
    if !has_matching {
        return;
    }

    gl.bind_vertex_array(Some(wardrobe_vao));
    for call in draws {
        if (call.alpha < 0.999) == translucent_pass {
            draw_solid_part(
                gl,
                solid,
                view,
                call.model,
                call.material,
                call.alpha,
                call.range,
            );
        }
    }
}

fn draw_3d_scene_into_fbo(
    pipeline: &mut GlPipelineState,
    target_fbo: Option<glow::Framebuffer>,
    pw: i32,
    ph: i32,
    aspect: f32,
    scene: &RenderScene,
) -> EvaluatedCatFrame3d {
    let frame = evaluate_cat_frame_3d(scene, aspect);
    update_dynamic_cat_mesh_3d(&frame, &mut pipeline.dynamic_scratch);
    match scene {
        RenderScene::Main(main) => {
            let pose = main.pet.pose();
            evaluate_wardrobe_draws_3d(
                &pipeline.wardrobe_mesh,
                &main.wardrobe,
                &pose,
                &frame.anchors,
                &mut pipeline.wardrobe_draws_scratch,
            );
            // SAFETY: Current GLES 3.0 context owning `pipeline.gl` is bound.
            unsafe {
                pipeline
                    .glb_cache
                    .sync_main_scene(&pipeline.gl, main, &pose, &frame.anchors);
            }
        }
        RenderScene::Guest(_) => {
            pipeline.wardrobe_draws_scratch.clear();
            pipeline.glb_cache.clear_active_draws();
        }
    }

    let gl = &pipeline.gl;

    // SAFETY: Current GLES 3.0 context and validated FBO/VAO/VBO/program handles are bound.
    unsafe {
        // Upload updated dynamic curved tubes (arms, tail, closed mouth)
        let dyn_v_bytes = core::slice::from_raw_parts(
            pipeline.dynamic_scratch.vertices.as_ptr().cast::<u8>(),
            pipeline.dynamic_scratch.vertices.len() * core::mem::size_of::<f32>(),
        );
        gl.bind_buffer(glow::ARRAY_BUFFER, Some(pipeline.dynamic_vbo));
        if dyn_v_bytes.len() > pipeline.dynamic_vbo_cap_bytes {
            pipeline.dynamic_vbo_cap_bytes = dyn_v_bytes.len().next_power_of_two();
            gl.buffer_data_size(
                glow::ARRAY_BUFFER,
                pipeline.dynamic_vbo_cap_bytes as i32,
                glow::DYNAMIC_DRAW,
            );
        }
        gl.buffer_sub_data_u8_slice(glow::ARRAY_BUFFER, 0, dyn_v_bytes);

        let dyn_i_bytes = core::slice::from_raw_parts(
            pipeline.dynamic_scratch.indices.as_ptr().cast::<u8>(),
            pipeline.dynamic_scratch.indices.len() * core::mem::size_of::<u16>(),
        );
        gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(pipeline.dynamic_ibo));
        if dyn_i_bytes.len() > pipeline.dynamic_ibo_cap_bytes {
            pipeline.dynamic_ibo_cap_bytes = dyn_i_bytes.len().next_power_of_two();
            gl.buffer_data_size(
                glow::ELEMENT_ARRAY_BUFFER,
                pipeline.dynamic_ibo_cap_bytes as i32,
                glow::DYNAMIC_DRAW,
            );
        }
        gl.buffer_sub_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, 0, dyn_i_bytes);
        gl.bind_buffer(glow::ARRAY_BUFFER, None);
        gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, None);

        // Bind target FBO and clear to 100% transparent premultiplied black
        gl.bind_framebuffer(glow::FRAMEBUFFER, target_fbo);
        gl.viewport(0, 0, pw, ph);
        gl.disable(glow::SCISSOR_TEST);
        gl.disable(glow::CULL_FACE);
        gl.disable(glow::POLYGON_OFFSET_FILL);
        gl.disable(glow::BLEND);
        gl.enable(glow::DEPTH_TEST);
        gl.depth_func(glow::LESS);
        gl.depth_mask(true);
        gl.clear_color(0.0, 0.0, 0.0, 0.0);
        gl.clear(glow::COLOR_BUFFER_BIT | glow::DEPTH_BUFFER_BIT);

        // --- Pass 1: Lineless Plush Fur (Body+Head, Rounded Ears, Hindpaws, Forepaws, Tail, Forelimbs) ---
        let bs = &frame.breed_style;
        let fur = &pipeline.fur;
        gl.use_program(Some(fur.program));
        gl.uniform_matrix_4_f32_slice(fur.u_proj.as_ref(), false, &frame.proj);
        gl.uniform_4_f32_slice(fur.u_bend.as_ref(), &frame.u_bend);
        gl.uniform_3_f32_slice(fur.u_head_rot.as_ref(), &frame.u_head_rot);
        gl.uniform_3_f32_slice(fur.u_torso_extra.as_ref(), &frame.u_torso_extra);

        gl.uniform_3_f32_slice(fur.u_fur.as_ref(), &bs.fur);
        gl.uniform_3_f32_slice(fur.u_light.as_ref(), &bs.light);
        gl.uniform_3_f32_slice(fur.u_dark.as_ref(), &bs.dark);
        gl.uniform_3_f32_slice(fur.u_patch_a.as_ref(), &bs.patch_a);
        gl.uniform_3_f32_slice(fur.u_patch_b.as_ref(), &bs.patch_b);
        gl.uniform_3_f32_slice(fur.u_point.as_ref(), &bs.point);
        gl.uniform_3_f32_slice(fur.u_inner.as_ref(), &bs.inner);
        gl.uniform_3_f32_slice(fur.u_paw_color.as_ref(), &bs.paw_color);
        gl.uniform_3_f32_slice(fur.u_ear_outer.as_ref(), &bs.ear_outer);
        gl.uniform_3_f32_slice(fur.u_tail_tip.as_ref(), &bs.tail_tip);
        gl.uniform_4_f32_slice(fur.u_flags_a.as_ref(), &bs.flags_a);
        gl.uniform_4_f32_slice(fur.u_flags_b.as_ref(), &bs.flags_b);
        gl.uniform_4_f32_slice(fur.u_flags_c.as_ref(), &bs.flags_c);
        gl.uniform_3_f32_slice(fur.u_plush.as_ref(), &bs.plush);
        gl.uniform_1_f32(fur.u_opacity.as_ref(), frame.opacity);

        gl.bind_vertex_array(Some(pipeline.static_vao));
        set_fur_model(gl, fur, frame.view, frame.anchors.cat_root);
        draw_mesh_range(gl, pipeline.static_mesh.body);

        set_fur_model(gl, fur, frame.view, frame.ear_left_model);
        draw_mesh_range(gl, pipeline.static_mesh.ear_left);

        set_fur_model(gl, fur, frame.view, frame.ear_right_model);
        draw_mesh_range(gl, pipeline.static_mesh.ear_right);

        set_fur_model(gl, fur, frame.view, frame.hindpaw_left_model);
        draw_mesh_range(gl, pipeline.static_mesh.hindpaw_unit);

        set_fur_model(gl, fur, frame.view, frame.hindpaw_right_model);
        draw_mesh_range(gl, pipeline.static_mesh.hindpaw_unit);

        set_fur_model(gl, fur, frame.view, frame.forepaw_left_model);
        draw_mesh_range(gl, pipeline.static_mesh.forepaw_unit);

        set_fur_model(gl, fur, frame.view, frame.forepaw_right_model);
        draw_mesh_range(gl, pipeline.static_mesh.forepaw_unit);

        gl.bind_vertex_array(Some(pipeline.dynamic_vao));
        set_fur_model(gl, fur, frame.view, mat4_identity());
        draw_mesh_range(gl, pipeline.dynamic_scratch.tail);
        draw_mesh_range(gl, pipeline.dynamic_scratch.arm_left);
        draw_mesh_range(gl, pipeline.dynamic_scratch.arm_right);

        // --- Pass 2: Studio Metallic / Solid Parts (Desk, Collar, Bell, Fish Name Tag, Nose, Mouth, Whiskers) ---
        let solid = &pipeline.solid;
        gl.use_program(Some(solid.program));
        gl.uniform_matrix_4_f32_slice(solid.u_proj.as_ref(), false, &frame.proj);
        gl.uniform_1_f32(solid.u_opacity.as_ref(), frame.opacity);

        gl.bind_vertex_array(Some(pipeline.static_vao));
        if frame.show_desk {
            draw_solid_part(
                gl,
                solid,
                frame.view,
                frame.desk_model,
                frame.desk_mat,
                1.0,
                pipeline.static_mesh.desk_slab,
            );
        }

        if frame.show_collar {
            draw_solid_part(
                gl,
                solid,
                frame.view,
                frame.collar_model,
                frame.collar_mat,
                1.0,
                pipeline.static_mesh.collar_strap,
            );
        }

        if frame.show_bell {
            let bell_gold = StudioMaterial3d {
                base_rgb: hex_rgb(0xEDB938),
                rim_rgb: hex_rgb(0xFFF4C8),
                params: [0.58, 36.0, 0.34],
            };
            let bell_slit_mat = StudioMaterial3d {
                base_rgb: hex_rgb(0x2B1E08),
                rim_rgb: hex_rgb(0x4A3510),
                params: [0.04, 8.0, 0.04],
            };
            draw_solid_part(
                gl,
                solid,
                frame.view,
                frame.bell_model,
                bell_gold,
                1.0,
                pipeline.static_mesh.bell_body,
            );
            draw_solid_part(
                gl,
                solid,
                frame.view,
                frame.bell_model,
                bell_gold,
                1.0,
                pipeline.static_mesh.bell_loop,
            );
            draw_solid_part(
                gl,
                solid,
                frame.view,
                frame.bell_model,
                bell_slit_mat,
                1.0,
                pipeline.static_mesh.bell_slit,
            );
        }

        if frame.show_fish_tag {
            let detail_mat = StudioMaterial3d {
                base_rgb: [
                    frame.fish_tag_mat.base_rgb[0] * 0.42,
                    frame.fish_tag_mat.base_rgb[1] * 0.42,
                    frame.fish_tag_mat.base_rgb[2] * 0.46,
                ],
                rim_rgb: frame.fish_tag_mat.rim_rgb,
                params: [0.22, 18.0, 0.16],
            };
            draw_solid_part(
                gl,
                solid,
                frame.view,
                frame.fish_tag_model,
                frame.fish_tag_mat,
                1.0,
                pipeline.static_mesh.fish_plaque,
            );
            draw_solid_part(
                gl,
                solid,
                frame.view,
                frame.fish_tag_model,
                frame.fish_tag_mat,
                1.0,
                pipeline.static_mesh.fish_ring,
            );
            draw_solid_part(
                gl,
                solid,
                frame.view,
                frame.fish_tag_model,
                detail_mat,
                1.0,
                pipeline.static_mesh.fish_detail,
            );
        }

        if let Some(nose_rgb) = bs.nose_rgb {
            let nose_mat = StudioMaterial3d {
                base_rgb: nose_rgb,
                rim_rgb: [1.0, 0.90, 0.93],
                params: [0.24, 24.0, 0.14],
            };
            draw_solid_part(
                gl,
                solid,
                frame.view,
                frame.anchors.head_mount,
                nose_mat,
                1.0,
                pipeline.static_mesh.nose,
            );
        }

        gl.enable(glow::POLYGON_OFFSET_FILL);
        gl.polygon_offset(-1.5, -1.5);
        let toe_mat = StudioMaterial3d {
            base_rgb: bs.toe_color,
            rim_rgb: bs.toe_color,
            params: [0.04, 8.0, 0.04],
        };
        draw_solid_part(
            gl,
            solid,
            frame.view,
            frame.forepaw_left_model,
            toe_mat,
            1.0,
            pipeline.static_mesh.forepaw_toes,
        );
        draw_solid_part(
            gl,
            solid,
            frame.view,
            frame.forepaw_right_model,
            toe_mat,
            1.0,
            pipeline.static_mesh.forepaw_toes,
        );

        if frame.open_mouth_amount > 0.03 {
            gl.polygon_offset(-2.5, -2.5);
            let cavity_mat = StudioMaterial3d {
                base_rgb: hex_rgb(0x6D2C3E),
                rim_rgb: hex_rgb(0x8C3D52),
                params: [0.05, 10.0, 0.04],
            };
            let tongue_mat = StudioMaterial3d {
                base_rgb: hex_rgb(0xFF9BB3),
                rim_rgb: hex_rgb(0xFFD0DC),
                params: [0.16, 18.0, 0.10],
            };
            draw_solid_part(
                gl,
                solid,
                frame.view,
                frame.open_mouth_model,
                cavity_mat,
                1.0,
                pipeline.static_mesh.yawn_cavity,
            );
            gl.polygon_offset(-3.5, -3.5);
            draw_solid_part(
                gl,
                solid,
                frame.view,
                frame.open_mouth_model,
                tongue_mat,
                1.0,
                pipeline.static_mesh.yawn_tongue,
            );
        } else if let Some(mouth_rgb) = bs.mouth_rgb {
            gl.polygon_offset(-2.0, -2.0);
            gl.bind_vertex_array(Some(pipeline.dynamic_vao));
            let mouth_mat = StudioMaterial3d {
                base_rgb: mouth_rgb,
                rim_rgb: mouth_rgb,
                params: [0.05, 10.0, 0.04],
            };
            draw_solid_part(
                gl,
                solid,
                frame.view,
                frame.anchors.head_mount,
                mouth_mat,
                1.0,
                pipeline.dynamic_scratch.closed_mouth,
            );
            gl.bind_vertex_array(Some(pipeline.static_vao));
        }
        gl.disable(glow::POLYGON_OFFSET_FILL);

        // Opaque 3D Wardrobe accessories (`headTop`, `face`, `neck`, `headset`, and custom `.glb` sidecars)
        draw_wardrobe_accessories(
            gl,
            solid,
            pipeline.wardrobe_vao,
            frame.view,
            &pipeline.wardrobe_draws_scratch,
            false,
        );
        pipeline
            .glb_cache
            .draw_pass(gl, frame.view, frame.proj, frame.opacity, false);
        gl.use_program(Some(solid.program));
        gl.bind_vertex_array(Some(pipeline.static_vao));

        // Semi-transparent dainty cheek whiskers (premultiplied alpha blend)
        gl.depth_mask(false);
        gl.enable(glow::BLEND);
        gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
        let whisker_mat = StudioMaterial3d {
            base_rgb: bs.whisker_rgb,
            rim_rgb: [1.0, 1.0, 1.0],
            params: [0.08, 12.0, 0.08],
        };
        draw_solid_part(
            gl,
            solid,
            frame.view,
            frame.anchors.head_mount,
            whisker_mat,
            bs.whisker_alpha,
            pipeline.static_mesh.whiskers,
        );

        // --- Pass 3: Face-Conforming Analytical Eyes & Cheek Blush Decals ---
        let eye = &pipeline.eye;
        gl.use_program(Some(eye.program));
        gl.enable(glow::POLYGON_OFFSET_FILL);
        gl.polygon_offset(-2.0, -2.0);
        // Composite smoothly onto opaque head fur while preserving exact `u_opacity` alpha channel!
        gl.blend_func_separate(glow::ONE, glow::ONE_MINUS_SRC_ALPHA, glow::ZERO, glow::ONE);

        let head_mvp = mat4_mul(frame.view_proj, frame.anchors.head_mount);
        gl.uniform_matrix_4_f32_slice(eye.u_mvp.as_ref(), false, &head_mvp);
        gl.uniform_1_f32(eye.u_opacity.as_ref(), frame.opacity);

        if frame.blush_alpha > 0.008 {
            gl.uniform_1_f32(eye.u_mode.as_ref(), 1.0);
            gl.uniform_3_f32_slice(eye.u_eye_top.as_ref(), &bs.blush_rgb);
            gl.uniform_1_f32(eye.u_blush_alpha.as_ref(), frame.blush_alpha);
            draw_mesh_range(gl, pipeline.static_mesh.blush_left);
            draw_mesh_range(gl, pipeline.static_mesh.blush_right);
        }

        gl.polygon_offset(-2.5, -2.5);
        gl.uniform_1_f32(eye.u_mode.as_ref(), 0.0);
        gl.uniform_3_f32_slice(eye.u_eye_top.as_ref(), &bs.eye_top);
        gl.uniform_3_f32_slice(eye.u_eye_bottom.as_ref(), &bs.eye_bottom);
        gl.uniform_3_f32_slice(eye.u_pupil_col.as_ref(), &bs.pupil_col);
        gl.uniform_3_f32_slice(eye.u_lid_col.as_ref(), &bs.lid_col);
        gl.uniform_2_f32_slice(eye.u_pupil_center.as_ref(), &frame.pupil_center);
        gl.uniform_2_f32_slice(eye.u_pupil_rad.as_ref(), &frame.pupil_rad);
        let style_vec = [
            bs.eye_style[0],
            frame.catchlight_style,
            bs.eye_style[2],
            bs.eye_style[3],
        ];
        gl.uniform_4_f32_slice(eye.u_style.as_ref(), &style_vec);
        gl.uniform_4_f32_slice(eye.u_expr_b.as_ref(), &frame.eye_expr_b);

        gl.uniform_1_f32(eye.u_side.as_ref(), -1.0);
        gl.uniform_4_f32_slice(eye.u_expr_a.as_ref(), &frame.eye_expr_a_left);
        draw_mesh_range(gl, pipeline.static_mesh.eye_left);

        gl.uniform_1_f32(eye.u_side.as_ref(), 1.0);
        gl.uniform_4_f32_slice(eye.u_expr_a.as_ref(), &frame.eye_expr_a_right);
        draw_mesh_range(gl, pipeline.static_mesh.eye_right);

        gl.disable(glow::POLYGON_OFFSET_FILL);

        // Translucent 3D Wardrobe parts (e.g. `round-glasses` tinted lenses & `BLEND` `.glb` accessories)
        if pipeline
            .wardrobe_draws_scratch
            .iter()
            .any(|d| d.alpha < 0.999)
        {
            gl.use_program(Some(solid.program));
            gl.uniform_matrix_4_f32_slice(solid.u_proj.as_ref(), false, &frame.proj);
            gl.uniform_1_f32(solid.u_opacity.as_ref(), frame.opacity);
            gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
            draw_wardrobe_accessories(
                gl,
                solid,
                pipeline.wardrobe_vao,
                frame.view,
                &pipeline.wardrobe_draws_scratch,
                true,
            );
        }
        if pipeline.glb_cache.has_translucent_draws() {
            gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
            pipeline
                .glb_cache
                .draw_pass(gl, frame.view, frame.proj, frame.opacity, true);
        }

        gl.bind_vertex_array(None);
        gl.disable(glow::BLEND);
        gl.depth_mask(true);
    }

    frame
}

fn choose_rgba8_es3_config(
    libs: &DynamicEglLibs,
    egl_display: EGLDisplay,
    surface_type_mask: EGLint,
) -> Result<EGLConfig, EglError> {
    for min_depth in [16, 0] {
        let attribs: [EGLint; 15] = [
            EGL_SURFACE_TYPE,
            surface_type_mask,
            EGL_RENDERABLE_TYPE,
            EGL_OPENGL_ES3_BIT,
            EGL_RED_SIZE,
            8,
            EGL_GREEN_SIZE,
            8,
            EGL_BLUE_SIZE,
            8,
            EGL_ALPHA_SIZE,
            8,
            EGL_DEPTH_SIZE,
            min_depth,
            EGL_NONE,
        ];
        let mut config: EGLConfig = core::ptr::null_mut();
        let mut num_configs: EGLint = 0;
        // SAFETY: `egl_display` is initialized and `attribs` is `EGL_NONE`-terminated.
        let ok = unsafe {
            (libs.egl_choose_config)(
                egl_display,
                attribs.as_ptr(),
                &mut config,
                1,
                &mut num_configs,
            )
        };
        if ok != EGL_FALSE && num_configs > 0 && !config.is_null() {
            return Ok(config);
        }
    }

    Err(EglError::EglCall {
        step: "eglChooseConfig(RGBA8, ALPHA=8, ES3)",
        egl_error: libs.last_error(),
        detail: "no transparent RGBA8 OpenGL ES 3.0 config found".to_string(),
    })
}

fn compile_program(
    gl: &glow::Context,
    vert_src: &str,
    frag_src: &str,
    label: &str,
) -> Result<glow::Program, EglError> {
    // SAFETY: Executes shader creation, compilation, linking, and cleanup on an active GLES 3.0 context.
    unsafe {
        let program = gl.create_program().map_err(EglError::GlesInit)?;
        let vert = match compile_shader(gl, glow::VERTEX_SHADER, vert_src, label) {
            Ok(s) => s,
            Err(err) => {
                gl.delete_program(program);
                return Err(err);
            }
        };
        let frag = match compile_shader(gl, glow::FRAGMENT_SHADER, frag_src, label) {
            Ok(s) => s,
            Err(err) => {
                gl.delete_shader(vert);
                gl.delete_program(program);
                return Err(err);
            }
        };

        gl.attach_shader(program, vert);
        gl.attach_shader(program, frag);
        gl.link_program(program);

        let linked = gl.get_program_link_status(program);
        let log = if linked {
            String::new()
        } else {
            gl.get_program_info_log(program)
        };

        gl.detach_shader(program, vert);
        gl.detach_shader(program, frag);
        gl.delete_shader(vert);
        gl.delete_shader(frag);

        if !linked {
            gl.delete_program(program);
            return Err(EglError::GlesInit(format!(
                "{label} shader link failed: {log}"
            )));
        }

        Ok(program)
    }
}

unsafe fn compile_shader(
    gl: &glow::Context,
    shader_type: u32,
    source: &str,
    label: &str,
) -> Result<glow::Shader, EglError> {
    let shader = gl.create_shader(shader_type).map_err(EglError::GlesInit)?;
    gl.shader_source(shader, source);
    gl.compile_shader(shader);
    if !gl.get_shader_compile_status(shader) {
        let log = gl.get_shader_info_log(shader);
        gl.delete_shader(shader);
        return Err(EglError::GlesInit(format!(
            "{label} shader compile failed: {log}"
        )));
    }
    Ok(shader)
}

fn create_msaa_target(gl: &glow::Context, pw: i32, ph: i32) -> Result<SurfaceMsaaTarget, EglError> {
    // SAFETY: Active GLES 3.0 context is bound; errors are drained and checked after each allocation attempt.
    unsafe {
        while gl.get_error() != glow::NO_ERROR {}
        let max_samples = gl.get_parameter_i32(glow::MAX_SAMPLES).max(1);
        let candidates = msaa_sample_candidates(max_samples);

        for samples in candidates {
            for depth_fmt in [glow::DEPTH_COMPONENT24, glow::DEPTH_COMPONENT16] {
                while gl.get_error() != glow::NO_ERROR {}

                let Ok(fbo) = gl.create_framebuffer() else {
                    continue;
                };
                let Ok(color_rbo) = gl.create_renderbuffer() else {
                    gl.delete_framebuffer(fbo);
                    continue;
                };
                let Ok(depth_rbo) = gl.create_renderbuffer() else {
                    gl.delete_renderbuffer(color_rbo);
                    gl.delete_framebuffer(fbo);
                    continue;
                };

                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));

                gl.bind_renderbuffer(glow::RENDERBUFFER, Some(color_rbo));
                if samples > 1 {
                    gl.renderbuffer_storage_multisample(
                        glow::RENDERBUFFER,
                        samples,
                        glow::RGBA8,
                        pw,
                        ph,
                    );
                } else {
                    gl.renderbuffer_storage(glow::RENDERBUFFER, glow::RGBA8, pw, ph);
                }
                gl.framebuffer_renderbuffer(
                    glow::FRAMEBUFFER,
                    glow::COLOR_ATTACHMENT0,
                    glow::RENDERBUFFER,
                    Some(color_rbo),
                );

                gl.bind_renderbuffer(glow::RENDERBUFFER, Some(depth_rbo));
                if samples > 1 {
                    gl.renderbuffer_storage_multisample(
                        glow::RENDERBUFFER,
                        samples,
                        depth_fmt,
                        pw,
                        ph,
                    );
                } else {
                    gl.renderbuffer_storage(glow::RENDERBUFFER, depth_fmt, pw, ph);
                }
                gl.framebuffer_renderbuffer(
                    glow::FRAMEBUFFER,
                    glow::DEPTH_ATTACHMENT,
                    glow::RENDERBUFFER,
                    Some(depth_rbo),
                );

                gl.bind_renderbuffer(glow::RENDERBUFFER, None);
                let err = gl.get_error();
                let status = gl.check_framebuffer_status(glow::FRAMEBUFFER);
                gl.bind_framebuffer(glow::FRAMEBUFFER, None);

                if err == glow::NO_ERROR && status == glow::FRAMEBUFFER_COMPLETE {
                    tracing::debug!(
                        "allocated {}x{} offscreen MSAA FBO ({}x samples)",
                        pw,
                        ph,
                        samples
                    );
                    return Ok(SurfaceMsaaTarget {
                        fbo,
                        color_rbo,
                        depth_rbo,
                        samples,
                        width: pw,
                        height: ph,
                    });
                }

                gl.delete_renderbuffer(depth_rbo);
                gl.delete_renderbuffer(color_rbo);
                gl.delete_framebuffer(fbo);
            }
        }
    }

    Err(EglError::GlesInit(format!(
        "failed creating complete {pw}x{ph} offscreen FBO across 4x/2x/1x sample tiers"
    )))
}

fn destroy_msaa_target(gl: &glow::Context, msaa: SurfaceMsaaTarget) {
    // SAFETY: `msaa` handles were created on `gl` and are deleted once.
    unsafe {
        gl.delete_renderbuffer(msaa.depth_rbo);
        gl.delete_renderbuffer(msaa.color_rbo);
        gl.delete_framebuffer(msaa.fbo);
    }
}

fn destroy_gl_pipeline(pipeline: GlPipelineState) {
    let gl = &pipeline.gl;
    // SAFETY: `pipeline` handles were created on `gl` and are deleted once on teardown.
    unsafe {
        gl.delete_texture(pipeline.overlay_tex);
        gl.delete_vertex_array(pipeline.overlay_vao);
        gl.delete_buffer(pipeline.dynamic_ibo);
        gl.delete_buffer(pipeline.dynamic_vbo);
        gl.delete_vertex_array(pipeline.dynamic_vao);
        pipeline.glb_cache.destroy(gl);
        gl.delete_buffer(pipeline.wardrobe_ibo);
        gl.delete_buffer(pipeline.wardrobe_vbo);
        gl.delete_vertex_array(pipeline.wardrobe_vao);
        gl.delete_buffer(pipeline.static_ibo);
        gl.delete_buffer(pipeline.static_vbo);
        gl.delete_vertex_array(pipeline.static_vao);
        gl.delete_program(pipeline.overlay_program);
        gl.delete_program(pipeline.solid.program);
        gl.delete_program(pipeline.eye.program);
        gl.delete_program(pipeline.fur.program);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::renderer::MainPetScene;
    use kurocat_core::{
        all_breeds, ClickTarget, CollarColor, NameTagMaterial, PawSide, PetExpression, PetState,
    };

    const EGL_PLATFORM_SURFACELESS_MESA: u32 = 0x31DD;

    #[test]
    fn gles300_shaders_satisfy_version_header_and_zero_outline_invariants() {
        for (name, src) in [
            ("FUR_VERT", FUR_VERT_SRC),
            ("FUR_FRAG", FUR_FRAG_SRC),
            ("EYE_VERT", EYE_VERT_SRC),
            ("EYE_FRAG", EYE_FRAG_SRC),
            ("SOLID_VERT", SOLID_VERT_SRC),
            ("SOLID_FRAG", SOLID_FRAG_SRC),
            ("OVERLAY_VERT", OVERLAY_VERT_SRC),
            ("OVERLAY_FRAG", OVERLAY_FRAG_SRC),
            ("GLB_VERT", GLB_VERT_SRC),
            ("GLB_FRAG", GLB_FRAG_SRC),
        ] {
            assert!(
                src.starts_with("#version 300 es\n"),
                "{name} must start with exact `#version 300 es` header"
            );
            assert!(
                src.contains("precision highp float;"),
                "{name} must declare uniform-compatible `precision highp float;`"
            );
        }
    }

    /// Try opening a surfaceless Mesa EGL + GLES 3.0+ context for real GPU shader compilation
    /// and 4x MSAA offscreen FBO rendering verification (returns `None` on zero-EGL CI containers).
    fn try_open_surfaceless_gles3() -> Option<(DynamicEglLibs, EGLDisplay, EGLContext)> {
        let libs = DynamicEglLibs::open_system().ok()?;
        unsafe {
            let mut dpy = EGL_NO_DISPLAY;
            if let Some(get_plat) = libs.egl_get_platform_display {
                dpy = get_plat(
                    EGL_PLATFORM_SURFACELESS_MESA,
                    core::ptr::null_mut(),
                    core::ptr::null(),
                );
            }
            if dpy == EGL_NO_DISPLAY {
                if let Some(get_plat_ext) = libs.egl_get_platform_display_ext {
                    dpy = get_plat_ext(
                        EGL_PLATFORM_SURFACELESS_MESA,
                        core::ptr::null_mut(),
                        core::ptr::null(),
                    );
                }
            }
            if dpy == EGL_NO_DISPLAY {
                dpy = (libs.egl_get_display)(core::ptr::null_mut());
            }
            if dpy == EGL_NO_DISPLAY {
                return None;
            }

            let mut major = 0;
            let mut minor = 0;
            if (libs.egl_initialize)(dpy, &mut major, &mut minor) == EGL_FALSE {
                return None;
            }
            if (libs.egl_bind_api)(EGL_OPENGL_ES_API) == EGL_FALSE {
                let _ = (libs.egl_terminate)(dpy);
                return None;
            }

            let Ok(cfg) = choose_rgba8_es3_config(&libs, dpy, 0) else {
                let _ = (libs.egl_terminate)(dpy);
                return None;
            };
            let ctx_attribs = [EGL_CONTEXT_CLIENT_VERSION, 3, EGL_NONE];
            let ctx = (libs.egl_create_context)(dpy, cfg, EGL_NO_CONTEXT, ctx_attribs.as_ptr());
            if ctx == EGL_NO_CONTEXT {
                let _ = (libs.egl_terminate)(dpy);
                return None;
            }
            if (libs.egl_make_current)(dpy, EGL_NO_SURFACE, EGL_NO_SURFACE, ctx) == EGL_FALSE {
                let _ = (libs.egl_destroy_context)(dpy, ctx);
                let _ = (libs.egl_terminate)(dpy);
                return None;
            }
            Some((libs, dpy, ctx))
        }
    }

    fn render_offscreen_rgba8(
        pipeline: &mut GlPipelineState,
        pw: i32,
        ph: i32,
        scene: &RenderScene,
    ) -> (Vec<u8>, i32) {
        let msaa = create_msaa_target(&pipeline.gl, pw, ph).expect("create MSAA offscreen FBO");
        let samples = msaa.samples;
        let aspect = (pw as f32) / (ph as f32);

        draw_3d_scene_into_fbo(pipeline, Some(msaa.fbo), pw, ph, aspect, scene);

        let mut pixels = vec![0_u8; (pw as usize) * (ph as usize) * 4];
        unsafe {
            let gl = &pipeline.gl;
            let resolve_fbo = gl.create_framebuffer().expect("resolve fbo");
            let resolve_rbo = gl.create_renderbuffer().expect("resolve rbo");
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(resolve_fbo));
            gl.bind_renderbuffer(glow::RENDERBUFFER, Some(resolve_rbo));
            gl.renderbuffer_storage(glow::RENDERBUFFER, glow::RGBA8, pw, ph);
            gl.framebuffer_renderbuffer(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::RENDERBUFFER,
                Some(resolve_rbo),
            );
            assert_eq!(
                gl.check_framebuffer_status(glow::FRAMEBUFFER),
                glow::FRAMEBUFFER_COMPLETE
            );

            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(msaa.fbo));
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(resolve_fbo));
            gl.blit_framebuffer(
                0,
                0,
                pw,
                ph,
                0,
                0,
                pw,
                ph,
                glow::COLOR_BUFFER_BIT,
                glow::NEAREST,
            );

            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(resolve_fbo));
            gl.pixel_store_i32(glow::PACK_ALIGNMENT, 4);
            gl.read_pixels(
                0,
                0,
                pw,
                ph,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut pixels)),
            );

            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            gl.delete_renderbuffer(resolve_rbo);
            gl.delete_framebuffer(resolve_fbo);
        }
        destroy_msaa_target(&pipeline.gl, msaa);
        (pixels, samples)
    }

    #[test]
    fn host_mesa_gles3_compiles_all_shaders_and_renders_4x_msaa_transparent_8_breeds_across_fractional_scales(
    ) {
        let Some((libs, dpy, ctx)) = try_open_surfaceless_gles3() else {
            // Headless container without Mesa/EGL installed; pure-Rust geometry tests still run!
            return;
        };

        let mut pipeline = init_gl_pipeline_from_libs(&libs)
            .expect("all GLES 3.00 ES fur/eye/solid/overlay shaders must compile & link cleanly");

        // 1. Verify transparent corners, premultiplied RGBA8 invariant, and smooth 4x MSAA edges
        //    across 1.0x (315x330), 2.0x (630x660), and Niri 2.6667x (840x880)!
        let mut calico_pet = PetState::new("calico");
        calico_pet.opacity = 0.85;
        let calico_scene = RenderScene::Main(
            MainPetScene::new(calico_pet)
                .with_collar_color(CollarColor::Red)
                .with_name_tag("糯米")
                .with_name_tag_material(NameTagMaterial::Gold),
        );

        for (pw, ph) in [(315, 330), (630, 660), (840, 880)] {
            let (pixels, samples) = render_offscreen_rgba8(&mut pipeline, pw, ph, &calico_scene);
            assert!(samples >= 1);

            let px_at = |x: i32, y: i32| -> [u8; 4] {
                let idx = ((y as usize) * (pw as usize) + (x as usize)) * 4;
                [
                    pixels[idx],
                    pixels[idx + 1],
                    pixels[idx + 2],
                    pixels[idx + 3],
                ]
            };
            for (cx, cy) in [(0, 0), (pw - 1, 0), (0, ph - 1), (pw - 1, ph - 1)] {
                assert_eq!(
                    px_at(cx, cy),
                    [0, 0, 0, 0],
                    "corner ({cx}, {cy}) at {pw}x{ph} must be 100% transparent"
                );
            }

            let mut visible_count = 0_usize;
            let mut aa_edge_count = 0_usize;
            for &[r, g, b, a] in pixels.as_chunks::<4>().0 {
                // Allow ±1 ULP 8-bit MSAA rounding slack on premultiplied RGBA8 resolve
                assert!(
                    r <= a.saturating_add(1)
                        && g <= a.saturating_add(1)
                        && b <= a.saturating_add(1),
                    "premultiplied RGBA8 violated at {pw}x{ph}: [{r}, {g}, {b}, {a}]"
                );
                if a >= 24 {
                    visible_count += 1;
                }
                if a > 8 && a < 210 {
                    aa_edge_count += 1;
                }
            }
            assert!(
                visible_count > ((pw as usize * ph as usize) / 10),
                "expected substantial 3D cat silhouette at {pw}x{ph}, got {visible_count}"
            );
            if samples >= 2 {
                assert!(
                    aa_edge_count > 100,
                    "expected smooth MSAA anti-aliased edge pixels at {pw}x{ph} ({samples}x), got {aa_edge_count}"
                );
            }
        }

        // 2. Verify all 8 built-in breeds render distinct 3D pixels!
        let mut breed_frames: Vec<(&str, Vec<u8>)> = Vec::with_capacity(8);
        for breed in all_breeds() {
            let scene = RenderScene::main(PetState::new(breed.id));
            let (pixels, _) = render_offscreen_rgba8(&mut pipeline, 315, 330, &scene);
            for (prev_id, prev_px) in &breed_frames {
                assert_ne!(
                    &pixels, prev_px,
                    "3D rendered breed `{}` must differ visually from `{prev_id}`",
                    breed.id
                );
            }
            breed_frames.push((breed.id, pixels));
        }

        // 3. Verify CatPose animations (BongoCat paw tap, swan-neck tail-key, boop `> <`, dizzy spirals,
        //    and collar + fish name tag) visibly update rendered 3D pixels!
        let base_pet = PetState::new("ragdoll");
        let (rest_px, _) = render_offscreen_rgba8(
            &mut pipeline,
            315,
            330,
            &RenderScene::main(base_pet.clone()),
        );

        let mut tap_pet = base_pet.clone();
        tap_pet.on_key_down("KeyF", Some(PawSide::Left));
        tap_pet.tick(0.02);
        let (tap_px, _) =
            render_offscreen_rgba8(&mut pipeline, 315, 330, &RenderScene::main(tap_pet));
        assert_ne!(
            rest_px, tap_px,
            "3D BongoCat paw tap must visibly move arm/paw"
        );

        let mut boop_pet = base_pet.clone();
        boop_pet.trigger_click_reaction(ClickTarget::Nose);
        boop_pet.tick(0.05);
        let (boop_px, _) =
            render_offscreen_rgba8(&mut pipeline, 315, 330, &RenderScene::main(boop_pet));
        assert_ne!(
            rest_px, boop_px,
            "3D nose boop `> <` must visibly animate eyes & head"
        );

        let mut love_pet = base_pet.clone();
        love_pet.set_expression(PetExpression::Love);
        let (love_px, _) =
            render_offscreen_rgba8(&mut pipeline, 315, 330, &RenderScene::main(love_pet));
        assert_ne!(
            rest_px, love_px,
            "3D Love heart eyes must visibly differ from Neutral"
        );

        let mut dizzy_pet = base_pet.clone();
        dizzy_pet.on_drag_start();
        for dir in [1.0_f32, -1.0, 1.0, -1.0, 1.0] {
            for _ in 0..3 {
                dizzy_pet.on_drag_move(dir * 1300.0, 0.0);
                dizzy_pet.tick(0.03);
            }
        }
        let (dizzy_px, _) =
            render_offscreen_rgba8(&mut pipeline, 315, 330, &RenderScene::main(dizzy_pet));
        assert_ne!(
            rest_px, dizzy_px,
            "3D scruff drag & shake-to-dizzy spiral eyes must visibly update pixels"
        );

        let tag_scene = RenderScene::Main(
            MainPetScene::new(base_pet)
                .with_collar_color(CollarColor::Blue)
                .with_name_tag("布偶")
                .with_name_tag_material(NameTagMaterial::Silver),
        );
        let (tag_px, _) = render_offscreen_rgba8(&mut pipeline, 315, 330, &tag_scene);
        assert_ne!(
            rest_px, tag_px,
            "3D collar + bell + fish pendulum name tag must visibly render on chest"
        );

        // 4. Verify all 10 built-in 3D Wardrobe accessories + `headset` render cleanly on Mesa GLES 3.0+
        //    with transparent corners and premultiplied RGBA8 invariant!
        for item in kurocat_core::BUILTIN_3D_ACCESSORIES {
            let mut ws = kurocat_core::WardrobeState::default();
            ws.equip_slot(item.slot, Some(item.id.to_string()));
            let acc_scene =
                RenderScene::Main(MainPetScene::new(PetState::new("ragdoll")).with_wardrobe(ws));
            let (acc_px, _) = render_offscreen_rgba8(&mut pipeline, 315, 330, &acc_scene);
            assert_ne!(
                rest_px, acc_px,
                "3D built-in accessory `{}` must visibly render onto the 3D cat",
                item.id
            );
            assert_eq!(&acc_px[0..4], &[0, 0, 0, 0]);
            for &[r, g, b, a] in acc_px.as_chunks::<4>().0 {
                assert!(
                    r <= a.saturating_add(1)
                        && g <= a.saturating_add(1)
                        && b <= a.saturating_add(1),
                    "premultiplied RGBA8 violated with accessory `{}`: [{r}, {g}, {b}, {a}]",
                    item.id
                );
            }
        }
        let mut hs_ws = kurocat_core::WardrobeState::default();
        hs_ws.set_headset_enabled(true);
        let hs_scene =
            RenderScene::Main(MainPetScene::new(PetState::new("ragdoll")).with_wardrobe(hs_ws));
        let (hs_px, _) = render_offscreen_rgba8(&mut pipeline, 315, 330, &hs_scene);
        assert_ne!(
            rest_px, hs_px,
            "3D neon gaming headset must visibly render onto the 3D cat"
        );

        // 5. Verify custom `.glb` sidecar uploads lazily once, renders visibly on `headTop`,
        //    and evicts GPU buffers cleanly when removed from `WardrobeState`!
        let tmp_profile = tempfile::tempdir().expect("temp profile dir");
        let tri_positions: [[f32; 3]; 3] = [[-0.5, 0.0, 0.1], [0.5, 0.0, 0.1], [0.0, 0.9, 0.1]];
        let mut tri_bin = Vec::with_capacity(36);
        for p in tri_positions {
            for f in p {
                tri_bin.extend_from_slice(&f.to_le_bytes());
            }
        }
        let mut tri_json = serde_json::to_vec(&serde_json::json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [{ "nodes": [0] }],
            "nodes": [{ "mesh": 0 }],
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 }, "material": 0 }] }],
            "materials": [{
                "pbrMetallicRoughness": { "baseColorFactor": [0.95, 0.25, 0.35, 1.0] }
            }],
            "buffers": [{ "byteLength": tri_bin.len() }],
            "bufferViews": [{ "buffer": 0, "byteOffset": 0, "byteLength": tri_bin.len() }],
            "accessors": [{
                "bufferView": 0,
                "componentType": 5126,
                "count": 3,
                "type": "VEC3",
                "min": [-0.5, 0.0, 0.1],
                "max": [0.5, 0.9, 0.1]
            }]
        }))
        .unwrap();
        while !tri_json.len().is_multiple_of(4) {
            tri_json.push(b' ');
        }
        let total_glb_len = (12 + 8 + tri_json.len() + 8 + tri_bin.len()) as u32;
        let mut crown_glb = Vec::with_capacity(total_glb_len as usize);
        crown_glb.extend_from_slice(b"glTF");
        crown_glb.extend_from_slice(&2_u32.to_le_bytes());
        crown_glb.extend_from_slice(&total_glb_len.to_le_bytes());
        crown_glb.extend_from_slice(&(tri_json.len() as u32).to_le_bytes());
        crown_glb.extend_from_slice(b"JSON");
        crown_glb.extend_from_slice(&tri_json);
        crown_glb.extend_from_slice(&(tri_bin.len() as u32).to_le_bytes());
        crown_glb.extend_from_slice(b"BIN\0");
        crown_glb.extend_from_slice(&tri_bin);

        let mut glb_ws = kurocat_core::WardrobeState::default();
        let imported_acc = kurocat_core::import_glb_bytes_accessory(
            tmp_profile.path(),
            &crown_glb,
            "ruby_crown",
            kurocat_core::WardrobeSlot::HeadTop,
            Some("红宝皇冠"),
            &mut glb_ws,
        )
        .expect("import test crown .glb");
        assert_eq!(pipeline.glb_cache.ready_asset_count(), 0);

        let glb_scene = RenderScene::Main(
            MainPetScene::new(PetState::new("ragdoll"))
                .with_wardrobe(glb_ws.clone())
                .with_profile_dir(tmp_profile.path()),
        );
        let (glb_px, _) = render_offscreen_rgba8(&mut pipeline, 315, 330, &glb_scene);
        assert_eq!(pipeline.glb_cache.ready_asset_count(), 1);
        assert_ne!(
            rest_px, glb_px,
            "custom .glb sidecar accessory must visibly render on 3D cat headTop"
        );

        kurocat_core::remove_imported_accessory(tmp_profile.path(), &imported_acc.id, &mut glb_ws)
            .expect("remove test crown .glb");
        let cleared_scene = RenderScene::Main(
            MainPetScene::new(PetState::new("ragdoll"))
                .with_wardrobe(glb_ws)
                .with_profile_dir(tmp_profile.path()),
        );
        let (cleared_px, _) = render_offscreen_rgba8(&mut pipeline, 315, 330, &cleared_scene);
        assert_eq!(pipeline.glb_cache.ready_asset_count(), 0);
        assert_eq!(cleared_px, rest_px);

        destroy_gl_pipeline(pipeline);
        unsafe {
            let _ = (libs.egl_make_current)(dpy, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
            let _ = (libs.egl_destroy_context)(dpy, ctx);
            let _ = (libs.egl_terminate)(dpy);
        }
    }
}
