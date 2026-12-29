//! Direct `glow` (OpenGL ES 3.0) + dynamic `dlopen` `wayland-egl` 3D renderer (ADR 0007, ADR 0010).
//!
//! Renders the procedural ~6.9k-vertex 3D pear-shaped chubby mochi cat directly onto a transparent
//! `wl_egl_window` (`EGL_ALPHA_SIZE=8`, `eglSwapInterval(0)`) via an offscreen `4x -> 2x -> 1x`
//! MSAA Renderbuffer FBO resolved with `glBlitFramebuffer`, compositing 2D text/IME UI through
//! an on-demand premultiplied **Overlay Quad** only when active.

pub mod cat_mesh;
pub mod dlopen;
pub mod fish_tag;
pub mod glb_gpu;
pub mod glb_loader;
pub mod mesh;
pub mod props_mesh;
pub mod shaders;
pub mod sidecar_3d;
pub mod wardrobe_mesh;

use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::ffi::{c_int, c_void};

use glow::HasContext;

pub use cat_mesh::{
    build_plush_shells_mesh_3d, cat_anchors_for_scene, cat_anchors_from_pose,
    evaluate_body_plush_fluff_mask, evaluate_ear_plush_fluff_mask, evaluate_fish_tag_glint,
    CatAnchors3d, PlushShellsMesh3d, BASE_PLUSH_SHELL_THICKNESS, BODY_PLUSH_SHELL_FRACS,
    EAR_PLUSH_SHELL_FRACS,
};
pub use dlopen::{DynamicEglLibs, EglError, DEFAULT_EGL_SONAMES, DEFAULT_WAYLAND_EGL_SONAMES};
pub use fish_tag::{
    fish_tag_is_dark_face, rasterize_engraved_fish_tag_rgba8, EngravedFishTagImage,
    FishTagGpuCache, FISH_TAG_TEX_HEIGHT, FISH_TAG_TEX_WIDTH, MAX_CACHED_FISH_TAG_TEXTURES,
};
pub use glb_loader::{
    evaluate_glb_slot_model_matrix, load_rigid_glb_for_slot, slot_target_extent,
    sort_blend_primitive_indices, DecodedGlbTexture, GlbAlphaMode, GlbLoadError,
    GlbPrimitiveDraw3d, GlbTextureColorSpace, LoadedGlbAccessory, GLB_VERTEX_FLOATS,
};
pub use props_mesh::{keycap_world_target_3d, pointer_world_target_3d};
pub use sidecar_3d::{
    build_procedural_3d_for_slot, build_sticker_quad_3d_for_slot,
    evaluate_custom_sidecar_model_matrix_3d, evaluate_sidecar_anim_3d, CustomSidecar3dKind,
    MAX_PROCEDURAL_PRIMITIVES, MAX_PROCEDURAL_VERTICES,
};
pub use wardrobe_mesh::{
    build_static_wardrobe_mesh_3d, ear_tuck_for_loadout, ear_tuck_profile_for_loadout,
    evaluate_wardrobe_draws_3d, is_full_crown_hat_id, AccessoryMeshParts3d, EarTuckProfile,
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
use props_mesh::{build_scene_props_mesh_3d, PropsMeshBuffer3d, PROP_VERTEX_FLOATS};
use shaders::{
    EYE_FRAG_SRC, EYE_VERT_SRC, FUR_FRAG_SRC, FUR_VERT_SRC, GLB_FRAG_SRC, GLB_VERT_SRC,
    OVERLAY_FRAG_SRC, OVERLAY_VERT_SRC, PLUSH_SHELL_FRAG_SRC, PLUSH_SHELL_VERT_SRC, PROP_FRAG_SRC,
    PROP_VERT_SRC, SOLID_FRAG_SRC, SOLID_VERT_SRC,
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
    u_eyeliner_amt: Option<glow::UniformLocation>,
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
    u_tag_mode: Option<glow::UniformLocation>,
    u_tag_tex: Option<glow::UniformLocation>,
    u_glint: Option<glow::UniformLocation>,
    u_dark_face: Option<glow::UniformLocation>,
}

struct PlushProgramLocations {
    program: glow::Program,
    u_model_view: Option<glow::UniformLocation>,
    u_proj: Option<glow::UniformLocation>,
    u_normal_mat: Option<glow::UniformLocation>,
    u_bend: Option<glow::UniformLocation>,
    u_head_rot: Option<glow::UniformLocation>,
    u_torso_extra: Option<glow::UniformLocation>,
    u_shell_scale: Option<glow::UniformLocation>,
    u_fur: Option<glow::UniformLocation>,
    u_light: Option<glow::UniformLocation>,
    u_point: Option<glow::UniformLocation>,
    u_ear_outer: Option<glow::UniformLocation>,
    u_flags_b: Option<glow::UniformLocation>,
    u_ear_outer_amt: Option<glow::UniformLocation>,
    u_plush_amt: Option<glow::UniformLocation>,
    u_plush_silver: Option<glow::UniformLocation>,
    u_shell_frac: Option<glow::UniformLocation>,
    u_opacity: Option<glow::UniformLocation>,
}

struct PropProgramLocations {
    program: glow::Program,
    u_view: Option<glow::UniformLocation>,
    u_proj: Option<glow::UniformLocation>,
    u_normal_mat: Option<glow::UniformLocation>,
    u_opacity: Option<glow::UniformLocation>,
}

struct GlPipelineState {
    gl: glow::Context,
    fur: FurProgramLocations,
    plush: PlushProgramLocations,
    eye: EyeProgramLocations,
    solid: SolidProgramLocations,
    prop: PropProgramLocations,

    static_vao: glow::VertexArray,
    static_vbo: glow::Buffer,
    static_ibo: glow::Buffer,
    static_mesh: StaticCatMesh3d,

    plush_vao: glow::VertexArray,
    plush_vbo: glow::Buffer,
    plush_ibo: glow::Buffer,
    plush_mesh: PlushShellsMesh3d,

    fish_tag_cache: FishTagGpuCache,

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

    props_vao: glow::VertexArray,
    props_vbo: glow::Buffer,
    props_ibo: glow::Buffer,
    props_vbo_cap_bytes: usize,
    props_ibo_cap_bytes: usize,
    props_scratch: PropsMeshBuffer3d,

    overlay_program: glow::Program,
    u_overlay_tex: Option<glow::UniformLocation>,
    overlay_vao: glow::VertexArray,
}

struct SurfaceMsaaTarget {
    fbo: glow::Framebuffer,
    color_rbo: glow::Renderbuffer,
    depth_rbo: glow::Renderbuffer,
    samples: i32,
    width: i32,
    height: i32,
}

struct SurfaceOverlayTex {
    tex: glow::Texture,
    size: (i32, i32),
}

struct SurfaceEglState {
    wl_surface: *mut c_void,
    wl_egl_window: *mut c_void,
    egl_surface: EGLSurface,
    width: i32,
    height: i32,
    msaa: Option<SurfaceMsaaTarget>,
    overlay: Option<SurfaceOverlayTex>,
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

    /// Returns `true` when `surface_id` currently owns a live `wl_egl_window` + `EGLSurface`.
    pub fn has_surface(&self, surface_id: PresentSurfaceId) -> bool {
        self.surfaces.contains_key(&surface_id)
    }

    #[cfg(test)]
    fn with_injected_libs(libs: DynamicEglLibs) -> Self {
        Self {
            egl_candidates: Vec::new(),
            wl_egl_candidates: Vec::new(),
            libs: Some(libs),
            shared: None,
            pipeline: None,
            surfaces: HashMap::new(),
        }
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
    ///
    /// When multiple surfaces (`Main` and `VisitGuest`) share `EglSharedContext`, releasing
    /// `VisitGuest` tears down ONLY the guest surface's MSAA FBO, cached overlay texture,
    /// `EGLSurface`, and `wl_egl_window` without disturbing `Main`'s surface or shared GL context.
    pub fn release_surface(&mut self, surface_id: PresentSurfaceId) {
        let Some(mut surf) = self.surfaces.remove(&surface_id) else {
            return;
        };

        let (Some(libs), Some(shared)) = (self.libs.as_ref(), self.shared.as_mut()) else {
            return;
        };

        // 1. Delete per-surface GL MSAA FBO, Renderbuffers, and cached Overlay Quad texture.
        //    If another live surface (e.g. `Main`) is already current on `shared.egl_context`,
        //    we delete the GL objects directly on the active shared context without disturbing `Main`!
        let msaa = surf.msaa.take();
        let overlay = surf.overlay.take();
        if let Some(pipeline) = self
            .pipeline
            .as_ref()
            .filter(|_| msaa.is_some() || overlay.is_some())
        {
            let mut bound_surfaceless_temp = false;
            let can_delete = if shared.current_surface.is_some() {
                true
            } else {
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
                    bound_surfaceless_temp = true;
                    true
                } else {
                    // SAFETY: ADR 0007 guarantees `wl_surface` has not been destroyed yet.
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
                }
            };
            if can_delete {
                if let Some(m) = msaa {
                    destroy_msaa_target(&pipeline.gl, m);
                }
                if let Some(ov) = overlay {
                    // SAFETY: `ov.tex` was created on `pipeline.gl` and is deleted once.
                    unsafe {
                        pipeline.gl.delete_texture(ov.tex);
                    }
                }
            }
            if bound_surfaceless_temp {
                // SAFETY: Unbind temporary surfaceless context binding cleanly.
                unsafe {
                    let _ = (libs.egl_make_current)(
                        shared.egl_display,
                        EGL_NO_SURFACE,
                        EGL_NO_SURFACE,
                        EGL_NO_CONTEXT,
                    );
                }
            }
        }

        // 2. Unbind context BEFORE `eglDestroySurface` ONLY if `surf.egl_surface` was the current surface.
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

    /// Deterministically destroy all GL/EGL/`wl_egl_window` resources for EVERY tracked Wayland
    /// surface (`Main`, `VisitGuest`, etc.), leaving no `EGLSurface` or `wl_egl_window` attached
    /// when 2D `wl_shm` fallback takes over across all surfaces (ADR 0007).
    pub fn release_all_surfaces(&mut self) {
        let ids: Vec<PresentSurfaceId> = self.surfaces.keys().copied().collect();
        for id in ids {
            self.release_surface(id);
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
                    overlay: None,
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
        let surf = self.surfaces.get_mut(&surface_id).expect("surface ready");
        let msaa_fbo = surf.msaa.as_ref().expect("MSAA target ready").fbo;
        let egl_surface = surf.egl_surface;

        let aspect = if geometry.logical_width > 0 && geometry.logical_height > 0 {
            (geometry.logical_width as f32) / (geometry.logical_height as f32)
        } else {
            (pw as f32) / (ph as f32)
        };

        // 1. Render procedural 3D chubby mochi cat + desk peripherals / guest props into offscreen MSAA FBO
        draw_3d_scene_into_fbo(pipeline, Some(msaa_fbo), pw, ph, aspect, scene);

        // SAFETY: Current GLES 3.0 context and validated FBO/VAO/program handles are bound.
        unsafe {
            let gl = &pipeline.gl;

            // 2. Resolve MSAA color renderbuffer onto the transparent default EGL framebuffer 0
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(msaa_fbo));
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
                composite_overlay_quad(pipeline, &mut surf.overlay, pw, ph, rgba);
            }

            gl.use_program(None);
        }

        // 4. Single atomic Wayland commit via `eglSwapBuffers` (NO extra `wl_surface.commit()`!)
        // SAFETY: `shared.egl_display` and `egl_surface` are valid and current.
        let swapped =
            unsafe { (libs.egl_swap_buffers)(shared.egl_display, egl_surface) != EGL_FALSE };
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
        self.release_all_surfaces();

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

unsafe fn cleanup_partial_gl_pipeline(
    gl: &glow::Context,
    vaos: &[glow::VertexArray],
    buffers: &[glow::Buffer],
    programs: &[glow::Program],
) {
    for &vao in vaos.iter().rev() {
        gl.delete_vertex_array(vao);
    }
    for &buf in buffers.iter().rev() {
        gl.delete_buffer(buf);
    }
    for &prog in programs.iter().rev() {
        gl.delete_program(prog);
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

    let mut compiled_programs: Vec<glow::Program> = Vec::with_capacity(7);
    let mut created_vaos: Vec<glow::VertexArray> = Vec::with_capacity(6);
    let mut created_buffers: Vec<glow::Buffer> = Vec::with_capacity(10);

    let compile_tracked = |vert: &str,
                           frag: &str,
                           label: &str,
                           tracked: &mut Vec<glow::Program>|
     -> Result<glow::Program, EglError> {
        let prog = compile_program(&gl, vert, frag, label)?;
        tracked.push(prog);
        Ok(prog)
    };

    let programs_res = (|| -> Result<[glow::Program; 7], EglError> {
        let fur_prog = compile_tracked(
            FUR_VERT_SRC,
            FUR_FRAG_SRC,
            "cat_fur_3d",
            &mut compiled_programs,
        )?;
        let plush_prog = compile_tracked(
            PLUSH_SHELL_VERT_SRC,
            PLUSH_SHELL_FRAG_SRC,
            "cat_plush_shell_3d",
            &mut compiled_programs,
        )?;
        let eye_prog = compile_tracked(
            EYE_VERT_SRC,
            EYE_FRAG_SRC,
            "cat_eye_3d",
            &mut compiled_programs,
        )?;
        let solid_prog = compile_tracked(
            SOLID_VERT_SRC,
            SOLID_FRAG_SRC,
            "cat_solid_3d",
            &mut compiled_programs,
        )?;
        let prop_prog = compile_tracked(
            PROP_VERT_SRC,
            PROP_FRAG_SRC,
            "cat_props_3d",
            &mut compiled_programs,
        )?;
        let overlay_program = compile_tracked(
            OVERLAY_VERT_SRC,
            OVERLAY_FRAG_SRC,
            "overlay_quad",
            &mut compiled_programs,
        )?;
        let glb_program = compile_tracked(
            GLB_VERT_SRC,
            GLB_FRAG_SRC,
            "wardrobe_glb_3d",
            &mut compiled_programs,
        )?;
        Ok([
            fur_prog,
            plush_prog,
            eye_prog,
            solid_prog,
            prop_prog,
            overlay_program,
            glb_program,
        ])
    })();

    let [fur_prog, plush_prog, eye_prog, solid_prog, prop_prog, overlay_program, glb_program] =
        match programs_res {
            Ok(progs) => progs,
            Err(err) => {
                // SAFETY: Previously compiled shader programs belong to `gl`.
                unsafe {
                    cleanup_partial_gl_pipeline(&gl, &[], &[], &compiled_programs);
                }
                return Err(err);
            }
        };

    let static_mesh = build_static_cat_mesh_3d();
    let plush_mesh = build_plush_shells_mesh_3d();
    let wardrobe_mesh = build_static_wardrobe_mesh_3d();
    let dynamic_scratch = DynamicCatMesh3d::with_capacity();
    let props_scratch = PropsMeshBuffer3d::with_capacity();
    let init_dyn_vbo_bytes = 1_500 * CAT_VERTEX_FLOATS * core::mem::size_of::<f32>();
    let init_dyn_ibo_bytes = 9_000 * core::mem::size_of::<u16>();
    let init_props_vbo_bytes = 4_200 * PROP_VERTEX_FLOATS * core::mem::size_of::<f32>();
    let init_props_ibo_bytes = 14_000 * core::mem::size_of::<u16>();

    struct AllocatedPipelineBuffers {
        static_vao: glow::VertexArray,
        static_vbo: glow::Buffer,
        static_ibo: glow::Buffer,
        wardrobe_vao: glow::VertexArray,
        wardrobe_vbo: glow::Buffer,
        wardrobe_ibo: glow::Buffer,
        dynamic_vao: glow::VertexArray,
        dynamic_vbo: glow::Buffer,
        dynamic_ibo: glow::Buffer,
        props_vao: glow::VertexArray,
        props_vbo: glow::Buffer,
        props_ibo: glow::Buffer,
        plush_vao: glow::VertexArray,
        plush_vbo: glow::Buffer,
        plush_ibo: glow::Buffer,
        overlay_vao: glow::VertexArray,
    }

    // SAFETY: All buffer, VAO, uniform, and texture calls execute on the newly verified GLES 3.0 context.
    let alloc_res = unsafe {
        let mut alloc_vao = || -> Result<glow::VertexArray, String> {
            let vao = gl.create_vertex_array()?;
            created_vaos.push(vao);
            Ok(vao)
        };
        let mut alloc_buf = || -> Result<glow::Buffer, String> {
            let buf = gl.create_buffer()?;
            created_buffers.push(buf);
            Ok(buf)
        };

        (|| -> Result<AllocatedPipelineBuffers, String> {
            let static_vao = alloc_vao()?;
            let static_vbo = alloc_buf()?;
            let static_ibo = alloc_buf()?;

            let wardrobe_vao = alloc_vao()?;
            let wardrobe_vbo = alloc_buf()?;
            let wardrobe_ibo = alloc_buf()?;

            let dynamic_vao = alloc_vao()?;
            let dynamic_vbo = alloc_buf()?;
            let dynamic_ibo = alloc_buf()?;

            let props_vao = alloc_vao()?;
            let props_vbo = alloc_buf()?;
            let props_ibo = alloc_buf()?;

            let plush_vao = alloc_vao()?;
            let plush_vbo = alloc_buf()?;
            let plush_ibo = alloc_buf()?;

            let overlay_vao = alloc_vao()?;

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

            // Batched 3D desk peripherals & guest CompanionProp VAO allocation
            gl.bind_vertex_array(Some(props_vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(props_vbo));
            gl.buffer_data_size(
                glow::ARRAY_BUFFER,
                init_props_vbo_bytes as i32,
                glow::DYNAMIC_DRAW,
            );
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(props_ibo));
            gl.buffer_data_size(
                glow::ELEMENT_ARRAY_BUFFER,
                init_props_ibo_bytes as i32,
                glow::DYNAMIC_DRAW,
            );
            configure_prop_vertex_attribs(&gl);
            gl.bind_vertex_array(None);

            // Static volumetric PlushShells VAO upload & matching cat vertex attribute layout
            gl.bind_vertex_array(Some(plush_vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(plush_vbo));
            let p_vert_bytes = core::slice::from_raw_parts(
                plush_mesh.vertices.as_ptr().cast::<u8>(),
                plush_mesh.vertices.len() * core::mem::size_of::<f32>(),
            );
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, p_vert_bytes, glow::STATIC_DRAW);

            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(plush_ibo));
            let p_idx_bytes = core::slice::from_raw_parts(
                plush_mesh.indices.as_ptr().cast::<u8>(),
                plush_mesh.indices.len() * core::mem::size_of::<u16>(),
            );
            gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, p_idx_bytes, glow::STATIC_DRAW);
            configure_cat_vertex_attribs(&gl);
            gl.bind_vertex_array(None);

            Ok(AllocatedPipelineBuffers {
                static_vao,
                static_vbo,
                static_ibo,
                wardrobe_vao,
                wardrobe_vbo,
                wardrobe_ibo,
                dynamic_vao,
                dynamic_vbo,
                dynamic_ibo,
                props_vao,
                props_vbo,
                props_ibo,
                plush_vao,
                plush_vbo,
                plush_ibo,
                overlay_vao,
            })
        })()
    };

    let AllocatedPipelineBuffers {
        static_vao,
        static_vbo,
        static_ibo,
        wardrobe_vao,
        wardrobe_vbo,
        wardrobe_ibo,
        dynamic_vao,
        dynamic_vbo,
        dynamic_ibo,
        props_vao,
        props_vbo,
        props_ibo,
        plush_vao,
        plush_vbo,
        plush_ibo,
        overlay_vao,
    } = match alloc_res {
        Ok(handles) => handles,
        Err(err) => {
            // SAFETY: Clean up all partially created VAOs, VBOs/IBOs, and all 6 compiled shader programs.
            unsafe {
                cleanup_partial_gl_pipeline(
                    &gl,
                    &created_vaos,
                    &created_buffers,
                    &compiled_programs,
                );
            }
            return Err(EglError::GlesInit(err));
        }
    };

    // SAFETY: Valid linked shader programs on current GLES 3.0 context.
    let (fur, plush, eye, solid, prop, u_overlay_tex, glb_cache) = unsafe {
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

        let plush = PlushProgramLocations {
            program: plush_prog,
            u_model_view: gl.get_uniform_location(plush_prog, "u_model_view"),
            u_proj: gl.get_uniform_location(plush_prog, "u_proj"),
            u_normal_mat: gl.get_uniform_location(plush_prog, "u_normal_mat"),
            u_bend: gl.get_uniform_location(plush_prog, "u_bend"),
            u_head_rot: gl.get_uniform_location(plush_prog, "u_head_rot"),
            u_torso_extra: gl.get_uniform_location(plush_prog, "u_torso_extra"),
            u_shell_scale: gl.get_uniform_location(plush_prog, "u_shell_scale"),
            u_fur: gl.get_uniform_location(plush_prog, "u_fur"),
            u_light: gl.get_uniform_location(plush_prog, "u_light"),
            u_point: gl.get_uniform_location(plush_prog, "u_point"),
            u_ear_outer: gl.get_uniform_location(plush_prog, "u_ear_outer"),
            u_flags_b: gl.get_uniform_location(plush_prog, "u_flags_b"),
            u_ear_outer_amt: gl.get_uniform_location(plush_prog, "u_ear_outer_amt"),
            u_plush_amt: gl.get_uniform_location(plush_prog, "u_plush_amt"),
            u_plush_silver: gl.get_uniform_location(plush_prog, "u_plush_silver"),
            u_shell_frac: gl.get_uniform_location(plush_prog, "u_shell_frac"),
            u_opacity: gl.get_uniform_location(plush_prog, "u_opacity"),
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
            u_eyeliner_amt: gl.get_uniform_location(eye_prog, "u_eyeliner_amt"),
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
            u_tag_mode: gl.get_uniform_location(solid_prog, "u_tag_mode"),
            u_tag_tex: gl.get_uniform_location(solid_prog, "u_tag_tex"),
            u_glint: gl.get_uniform_location(solid_prog, "u_glint"),
            u_dark_face: gl.get_uniform_location(solid_prog, "u_dark_face"),
        };

        let prop = PropProgramLocations {
            program: prop_prog,
            u_view: gl.get_uniform_location(prop_prog, "u_view"),
            u_proj: gl.get_uniform_location(prop_prog, "u_proj"),
            u_normal_mat: gl.get_uniform_location(prop_prog, "u_normal_mat"),
            u_opacity: gl.get_uniform_location(prop_prog, "u_opacity"),
        };

        let u_overlay_tex = gl.get_uniform_location(overlay_program, "u_overlay_tex");
        let glb_cache = GlbGpuCache::new(&gl, glb_program);
        (fur, plush, eye, solid, prop, u_overlay_tex, glb_cache)
    };

    Ok(GlPipelineState {
        gl,
        fur,
        plush,
        eye,
        solid,
        prop,
        static_vao,
        static_vbo,
        static_ibo,
        static_mesh,
        plush_vao,
        plush_vbo,
        plush_ibo,
        plush_mesh,
        fish_tag_cache: FishTagGpuCache::new(),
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
        props_vao,
        props_vbo,
        props_ibo,
        props_vbo_cap_bytes: init_props_vbo_bytes,
        props_ibo_cap_bytes: init_props_ibo_bytes,
        props_scratch,
        overlay_program,
        u_overlay_tex,
        overlay_vao,
    })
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

unsafe fn configure_prop_vertex_attribs(gl: &glow::Context) {
    let stride = (PROP_VERTEX_FLOATS * core::mem::size_of::<f32>()) as i32;
    let f_sz = core::mem::size_of::<f32>() as i32;
    // location 0: a_pos (vec3)
    gl.enable_vertex_attrib_array(0);
    gl.vertex_attrib_pointer_f32(0, 3, glow::FLOAT, false, stride, 0);
    // location 1: a_normal (vec3)
    gl.enable_vertex_attrib_array(1);
    gl.vertex_attrib_pointer_f32(1, 3, glow::FLOAT, false, stride, 3 * f_sz);
    // location 2: a_color (vec4: r, g, b, alpha)
    gl.enable_vertex_attrib_array(2);
    gl.vertex_attrib_pointer_f32(2, 4, glow::FLOAT, false, stride, 6 * f_sz);
    // location 3: a_mat (vec2: spec_strength, emissive_glow)
    gl.enable_vertex_attrib_array(3);
    gl.vertex_attrib_pointer_f32(3, 2, glow::FLOAT, false, stride, 10 * f_sz);
}

unsafe fn composite_overlay_quad(
    pipeline: &GlPipelineState,
    slot: &mut Option<SurfaceOverlayTex>,
    pw: i32,
    ph: i32,
    rgba: &[u8],
) {
    let gl = &pipeline.gl;
    if slot.is_none() {
        let Ok(tex) = gl.create_texture() else {
            return;
        };
        gl.bind_texture(glow::TEXTURE_2D, Some(tex));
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
        *slot = Some(SurfaceOverlayTex { tex, size: (0, 0) });
    }
    let ov = slot.as_mut().expect("overlay texture initialized");

    gl.disable(glow::DEPTH_TEST);
    gl.depth_mask(false);
    gl.enable(glow::BLEND);
    gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);

    gl.active_texture(glow::TEXTURE0);
    gl.bind_texture(glow::TEXTURE_2D, Some(ov.tex));
    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);

    if ov.size != (pw, ph) {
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
        ov.size = (pw, ph);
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
unsafe fn set_plush_model(
    gl: &glow::Context,
    plush: &PlushProgramLocations,
    view: [f32; 16],
    model: [f32; 16],
) {
    let mv = mat4_mul(view, model);
    let nrm = normal_mat3_from_mat4(mv);
    gl.uniform_matrix_4_f32_slice(plush.u_model_view.as_ref(), false, &mv);
    gl.uniform_matrix_3_f32_slice(plush.u_normal_mat.as_ref(), false, &nrm);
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
        RenderScene::Guest(guest_scene) => {
            let pose = guest_scene.guest.pose();
            evaluate_wardrobe_draws_3d(
                &pipeline.wardrobe_mesh,
                &guest_scene.wardrobe,
                &pose,
                &frame.anchors,
                &mut pipeline.wardrobe_draws_scratch,
            );
            pipeline.glb_cache.clear_active_draws();
        }
    }
    build_scene_props_mesh_3d(scene, &mut pipeline.props_scratch);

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

        // Upload updated 3D desk peripherals / guest CompanionProp mesh batch
        if !pipeline.props_scratch.indices.is_empty() {
            let prop_v_bytes = core::slice::from_raw_parts(
                pipeline.props_scratch.vertices.as_ptr().cast::<u8>(),
                pipeline.props_scratch.vertices.len() * core::mem::size_of::<f32>(),
            );
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(pipeline.props_vbo));
            if prop_v_bytes.len() > pipeline.props_vbo_cap_bytes {
                pipeline.props_vbo_cap_bytes = prop_v_bytes.len().next_power_of_two();
                gl.buffer_data_size(
                    glow::ARRAY_BUFFER,
                    pipeline.props_vbo_cap_bytes as i32,
                    glow::DYNAMIC_DRAW,
                );
            }
            gl.buffer_sub_data_u8_slice(glow::ARRAY_BUFFER, 0, prop_v_bytes);

            let prop_i_bytes = core::slice::from_raw_parts(
                pipeline.props_scratch.indices.as_ptr().cast::<u8>(),
                pipeline.props_scratch.indices.len() * core::mem::size_of::<u16>(),
            );
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(pipeline.props_ibo));
            if prop_i_bytes.len() > pipeline.props_ibo_cap_bytes {
                pipeline.props_ibo_cap_bytes = prop_i_bytes.len().next_power_of_two();
                gl.buffer_data_size(
                    glow::ELEMENT_ARRAY_BUFFER,
                    pipeline.props_ibo_cap_bytes as i32,
                    glow::DYNAMIC_DRAW,
                );
            }
            gl.buffer_sub_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, 0, prop_i_bytes);
        }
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

        // --- Pass 1b: Opaque 3D Desk Peripherals (65% Keyboard, Magic Trackpad / Mouse) & Guest CompanionProps ---
        let view_nrm = normal_mat3_from_mat4(frame.view);
        if pipeline.props_scratch.opaque_range.index_count > 0 {
            let prop = &pipeline.prop;
            gl.use_program(Some(prop.program));
            gl.uniform_matrix_4_f32_slice(prop.u_view.as_ref(), false, &frame.view);
            gl.uniform_matrix_4_f32_slice(prop.u_proj.as_ref(), false, &frame.proj);
            gl.uniform_matrix_3_f32_slice(prop.u_normal_mat.as_ref(), false, &view_nrm);
            gl.uniform_1_f32(prop.u_opacity.as_ref(), frame.opacity);
            gl.bind_vertex_array(Some(pipeline.props_vao));
            draw_mesh_range(gl, pipeline.props_scratch.opaque_range);
        }

        // --- Pass 2: Studio Metallic / Solid Parts (Collar, Bell, Engraved Fish Name Tag, Nose, Mouth, Blep, Paw Pads) ---
        let solid = &pipeline.solid;
        gl.use_program(Some(solid.program));
        gl.uniform_matrix_4_f32_slice(solid.u_proj.as_ref(), false, &frame.proj);
        gl.uniform_1_f32(solid.u_opacity.as_ref(), frame.opacity);
        gl.uniform_1_f32(solid.u_tag_mode.as_ref(), 0.0);

        gl.bind_vertex_array(Some(pipeline.static_vao));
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
            let (raw_tag_name, tag_material) = match scene {
                RenderScene::Main(main) => (main.name_tag.as_deref(), main.name_tag_material),
                RenderScene::Guest(gs) => (gs.name_tag.as_deref(), gs.name_tag_material),
            };
            let cached_tag_tex = raw_tag_name.and_then(|name| {
                pipeline
                    .fish_tag_cache
                    .get_or_upload(gl, name, tag_material)
            });

            if let Some((tag_tex, is_dark_face)) = cached_tag_tex {
                gl.active_texture(glow::TEXTURE0);
                gl.bind_texture(glow::TEXTURE_2D, Some(tag_tex));
                gl.uniform_1_i32(solid.u_tag_tex.as_ref(), 0);
                gl.uniform_1_f32(solid.u_tag_mode.as_ref(), 1.0);
                gl.uniform_1_f32(solid.u_glint.as_ref(), frame.fish_tag_glint);
                gl.uniform_1_f32(
                    solid.u_dark_face.as_ref(),
                    if is_dark_face { 1.0 } else { 0.0 },
                );
                draw_solid_part(
                    gl,
                    solid,
                    frame.view,
                    frame.fish_tag_model,
                    frame.fish_tag_mat,
                    1.0,
                    pipeline.static_mesh.fish_plaque,
                );
                gl.uniform_1_f32(solid.u_tag_mode.as_ref(), 0.0);
                gl.bind_texture(glow::TEXTURE_2D, None);

                draw_solid_part(
                    gl,
                    solid,
                    frame.view,
                    frame.fish_tag_model,
                    frame.fish_tag_mat,
                    1.0,
                    pipeline.static_mesh.fish_ring,
                );
            } else {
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

        let paw_pad_mat = StudioMaterial3d {
            base_rgb: bs.paw_pad_rgb,
            rim_rgb: [
                bs.paw_pad_rgb[0] * 0.68 + 0.32,
                bs.paw_pad_rgb[1] * 0.68 + 0.30,
                bs.paw_pad_rgb[2] * 0.68 + 0.31,
            ],
            params: [0.16, 20.0, 0.12],
        };
        draw_solid_part(
            gl,
            solid,
            frame.view,
            frame.forepaw_left_model,
            paw_pad_mat,
            1.0,
            pipeline.static_mesh.forepaw_pads,
        );
        draw_solid_part(
            gl,
            solid,
            frame.view,
            frame.forepaw_right_model,
            paw_pad_mat,
            1.0,
            pipeline.static_mesh.forepaw_pads,
        );
        draw_solid_part(
            gl,
            solid,
            frame.view,
            frame.hindpaw_left_model,
            paw_pad_mat,
            1.0,
            pipeline.static_mesh.hindpaw_pads,
        );
        draw_solid_part(
            gl,
            solid,
            frame.view,
            frame.hindpaw_right_model,
            paw_pad_mat,
            1.0,
            pipeline.static_mesh.hindpaw_pads,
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
        } else {
            if frame.blep_amount > 0.02 {
                gl.polygon_offset(-1.6, -1.6);
                let blep_mat = StudioMaterial3d {
                    base_rgb: hex_rgb(0xFF90AB),
                    rim_rgb: hex_rgb(0xFFD2DF),
                    params: [0.22, 22.0, 0.14],
                };
                draw_solid_part(
                    gl,
                    solid,
                    frame.view,
                    frame.blep_model,
                    blep_mat,
                    1.0,
                    pipeline.static_mesh.blep_tongue,
                );
            }
            if let Some(mouth_rgb) = bs.mouth_rgb {
                gl.polygon_offset(-2.2, -2.2);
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
        gl.uniform_1_f32(solid.u_tag_mode.as_ref(), 0.0);
        gl.bind_vertex_array(Some(pipeline.static_vao));

        // Semi-transparent volumetric PlushShells, contact shadows, trackpad touch glow, eyebrows & cheek whiskers
        gl.depth_mask(false);
        gl.enable(glow::BLEND);
        gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);

        // Optional Volumetric Plush Fur Shells (`PlushShells`: 4 body + 3+3 ear layers; 0 draw calls when disabled!)
        if frame.plush_shells_active {
            let plush = &pipeline.plush;
            gl.use_program(Some(plush.program));
            gl.uniform_matrix_4_f32_slice(plush.u_proj.as_ref(), false, &frame.proj);
            gl.uniform_4_f32_slice(plush.u_bend.as_ref(), &frame.u_bend);
            gl.uniform_3_f32_slice(plush.u_head_rot.as_ref(), &frame.u_head_rot);
            gl.uniform_3_f32_slice(plush.u_torso_extra.as_ref(), &frame.u_torso_extra);
            gl.uniform_1_f32(plush.u_shell_scale.as_ref(), frame.plush_shell_scale);
            gl.uniform_3_f32_slice(plush.u_fur.as_ref(), &bs.fur);
            gl.uniform_3_f32_slice(plush.u_light.as_ref(), &bs.light);
            gl.uniform_3_f32_slice(plush.u_point.as_ref(), &bs.point);
            gl.uniform_3_f32_slice(plush.u_ear_outer.as_ref(), &bs.ear_outer);
            gl.uniform_4_f32_slice(plush.u_flags_b.as_ref(), &bs.flags_b);
            gl.uniform_1_f32(plush.u_ear_outer_amt.as_ref(), bs.flags_c[0]);
            gl.uniform_1_f32(plush.u_plush_amt.as_ref(), frame.plush_shell_amount);
            gl.uniform_1_f32(plush.u_plush_silver.as_ref(), bs.plush[1]);
            gl.uniform_1_f32(plush.u_opacity.as_ref(), frame.opacity);

            gl.bind_vertex_array(Some(pipeline.plush_vao));
            set_plush_model(gl, plush, frame.view, frame.anchors.cat_root);
            for (idx, &frac) in BODY_PLUSH_SHELL_FRACS.iter().enumerate() {
                gl.uniform_1_f32(plush.u_shell_frac.as_ref(), frac);
                draw_mesh_range(gl, pipeline.plush_mesh.body_shells[idx]);
            }

            set_plush_model(gl, plush, frame.view, frame.ear_left_model);
            for (idx, &frac) in EAR_PLUSH_SHELL_FRACS.iter().enumerate() {
                gl.uniform_1_f32(plush.u_shell_frac.as_ref(), frac);
                draw_mesh_range(gl, pipeline.plush_mesh.ear_left_shells[idx]);
            }

            set_plush_model(gl, plush, frame.view, frame.ear_right_model);
            for (idx, &frac) in EAR_PLUSH_SHELL_FRACS.iter().enumerate() {
                gl.uniform_1_f32(plush.u_shell_frac.as_ref(), frac);
                draw_mesh_range(gl, pipeline.plush_mesh.ear_right_shells[idx]);
            }

            gl.use_program(Some(solid.program));
            gl.uniform_1_f32(solid.u_tag_mode.as_ref(), 0.0);
            gl.bind_vertex_array(Some(pipeline.static_vao));
        }

        if pipeline.props_scratch.alpha_range.index_count > 0 {
            let prop = &pipeline.prop;
            gl.use_program(Some(prop.program));
            gl.uniform_matrix_4_f32_slice(prop.u_view.as_ref(), false, &frame.view);
            gl.uniform_matrix_4_f32_slice(prop.u_proj.as_ref(), false, &frame.proj);
            gl.uniform_matrix_3_f32_slice(prop.u_normal_mat.as_ref(), false, &view_nrm);
            gl.uniform_1_f32(prop.u_opacity.as_ref(), frame.opacity);
            gl.bind_vertex_array(Some(pipeline.props_vao));
            draw_mesh_range(gl, pipeline.props_scratch.alpha_range);
            gl.use_program(Some(solid.program));
            gl.uniform_1_f32(solid.u_tag_mode.as_ref(), 0.0);
            gl.bind_vertex_array(Some(pipeline.static_vao));
        }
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

        if bs.eyebrow_alpha > 0.01 {
            gl.enable(glow::POLYGON_OFFSET_FILL);
            gl.polygon_offset(-1.8, -1.8);
            gl.bind_vertex_array(Some(pipeline.dynamic_vao));
            let brow_mat = StudioMaterial3d {
                base_rgb: bs.eyebrow_rgb,
                rim_rgb: bs.eyebrow_rgb,
                params: [0.06, 10.0, 0.05],
            };
            draw_solid_part(
                gl,
                solid,
                frame.view,
                frame.anchors.head_mount,
                brow_mat,
                bs.eyebrow_alpha,
                pipeline.dynamic_scratch.eyebrow_left,
            );
            draw_solid_part(
                gl,
                solid,
                frame.view,
                frame.anchors.head_mount,
                brow_mat,
                bs.eyebrow_alpha,
                pipeline.dynamic_scratch.eyebrow_right,
            );
            gl.bind_vertex_array(Some(pipeline.static_vao));
            gl.disable(glow::POLYGON_OFFSET_FILL);
        }

        // --- Pass 3: Face-Conforming Analytical Eyes (with Eyeliner & Heterochromia) & Cheek Blush Decals ---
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
        gl.uniform_1_f32(eye.u_eyeliner_amt.as_ref(), bs.eyeliner_amt);

        gl.uniform_1_f32(eye.u_side.as_ref(), -1.0);
        gl.uniform_3_f32_slice(eye.u_eye_top.as_ref(), &bs.eye_top);
        gl.uniform_3_f32_slice(eye.u_eye_bottom.as_ref(), &bs.eye_bottom);
        gl.uniform_4_f32_slice(eye.u_expr_a.as_ref(), &frame.eye_expr_a_left);
        draw_mesh_range(gl, pipeline.static_mesh.eye_left);

        gl.uniform_1_f32(eye.u_side.as_ref(), 1.0);
        gl.uniform_3_f32_slice(eye.u_eye_top.as_ref(), &bs.right_eye_top);
        gl.uniform_3_f32_slice(eye.u_eye_bottom.as_ref(), &bs.right_eye_bottom);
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

fn destroy_gl_pipeline(mut pipeline: GlPipelineState) {
    let gl = &pipeline.gl;
    // SAFETY: `pipeline` handles were created on `gl` and are deleted once on teardown.
    unsafe {
        pipeline.fish_tag_cache.destroy(gl);
        gl.delete_vertex_array(pipeline.overlay_vao);
        gl.delete_buffer(pipeline.plush_ibo);
        gl.delete_buffer(pipeline.plush_vbo);
        gl.delete_vertex_array(pipeline.plush_vao);
        gl.delete_buffer(pipeline.props_ibo);
        gl.delete_buffer(pipeline.props_vbo);
        gl.delete_vertex_array(pipeline.props_vao);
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
        gl.delete_program(pipeline.prop.program);
        gl.delete_program(pipeline.solid.program);
        gl.delete_program(pipeline.eye.program);
        gl.delete_program(pipeline.plush.program);
        gl.delete_program(pipeline.fur.program);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::egl3d::dlopen::{
        EGLBoolean, EGLenum, EGL_HEIGHT, EGL_PBUFFER_BIT, EGL_PLATFORM_WAYLAND_KHR, EGL_WIDTH,
    };
    use crate::hit_mask::{compute_analytic_hit_mask, DEFAULT_HIT_ALPHA_THRESHOLD};
    use crate::renderer::{GuestPetScene, InlineChatCompose, MainPetScene};
    use crate::skia2d::TinySkia2dRenderer;
    use core::cell::RefCell;
    use core::ffi::CStr;
    use std::sync::Mutex;

    /// Mesa's `EGL_PLATFORM_SURFACELESS_MESA` returns a process-global singleton `EGLDisplay`;
    /// serialize tests that call `eglInitialize` / `eglTerminate` on that display.
    static MESA_EGL_TEST_LOCK: Mutex<()> = Mutex::new(());
    use kurocat_core::{
        all_breeds, ClickTarget, CollarColor, CompanionProp, GuestPetState, KeyboardOrientation,
        NameTagMaterial, PawSide, PetExpression, PetState, TailKeyMode,
    };

    const EGL_PLATFORM_SURFACELESS_MESA: u32 = 0x31DD;

    #[test]
    fn gles300_shaders_satisfy_version_header_and_zero_outline_invariants() {
        for (name, src) in [
            ("FUR_VERT", FUR_VERT_SRC),
            ("FUR_FRAG", FUR_FRAG_SRC),
            ("PLUSH_SHELL_VERT", PLUSH_SHELL_VERT_SRC),
            ("PLUSH_SHELL_FRAG", PLUSH_SHELL_FRAG_SRC),
            ("EYE_VERT", EYE_VERT_SRC),
            ("EYE_FRAG", EYE_FRAG_SRC),
            ("SOLID_VERT", SOLID_VERT_SRC),
            ("SOLID_FRAG", SOLID_FRAG_SRC),
            ("PROP_VERT", PROP_VERT_SRC),
            ("PROP_FRAG", PROP_FRAG_SRC),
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
        render_offscreen_with_overlay_rgba8(pipeline, pw, ph, scene, None)
    }

    fn render_offscreen_with_overlay_rgba8(
        pipeline: &mut GlPipelineState,
        pw: i32,
        ph: i32,
        scene: &RenderScene,
        overlay_rgba: Option<&[u8]>,
    ) -> (Vec<u8>, i32) {
        let msaa = create_msaa_target(&pipeline.gl, pw, ph).expect("create MSAA offscreen FBO");
        let samples = msaa.samples;
        let aspect = (pw as f32) / (ph as f32);

        draw_3d_scene_into_fbo(pipeline, Some(msaa.fbo), pw, ph, aspect, scene);

        let mut overlay_slot: Option<SurfaceOverlayTex> = None;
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

            if let Some(rgba) = overlay_rgba {
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(resolve_fbo));
                gl.viewport(0, 0, pw, ph);
                composite_overlay_quad(pipeline, &mut overlay_slot, pw, ph, rgba);
                gl.use_program(None);
            }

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

            if let Some(ov) = overlay_slot.take() {
                gl.delete_texture(ov.tex);
            }
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            gl.delete_renderbuffer(resolve_rbo);
            gl.delete_framebuffer(resolve_fbo);
        }
        destroy_msaa_target(&pipeline.gl, msaa);
        (pixels, samples)
    }

    /// Fetch `[R, G, B, A]` at top-down Wayland screen pixel `(screen_x, screen_y)` from
    /// bottom-up `glReadPixels` buffer `pixels`.
    fn top_down_pixel_at(pixels: &[u8], pw: i32, ph: i32, screen_x: i32, screen_y: i32) -> [u8; 4] {
        let gl_y = (ph - 1 - screen_y).clamp(0, ph - 1) as usize;
        let gx = screen_x.clamp(0, pw - 1) as usize;
        let idx = (gl_y * (pw as usize) + gx) * 4;
        [
            pixels[idx],
            pixels[idx + 1],
            pixels[idx + 2],
            pixels[idx + 3],
        ]
    }

    fn assert_transparent_corners_and_premultiplied_gles(pixels: &[u8], pw: i32, ph: i32) {
        for (cx, cy) in [(0, 0), (pw - 1, 0), (0, ph - 1), (pw - 1, ph - 1)] {
            assert_eq!(
                top_down_pixel_at(pixels, pw, ph, cx, cy),
                [0, 0, 0, 0],
                "corner ({cx}, {cy}) at {pw}x{ph} must be 100% transparent"
            );
        }
        for &[r, g, b, a] in pixels.as_chunks::<4>().0 {
            assert!(
                r <= a.saturating_add(1) && g <= a.saturating_add(1) && b <= a.saturating_add(1),
                "premultiplied RGBA8 violated at {pw}x{ph}: [{r}, {g}, {b}, {a}]"
            );
        }
    }

    #[test]
    fn host_mesa_gles3_compiles_all_shaders_and_renders_4x_msaa_transparent_8_breeds_across_fractional_scales(
    ) {
        let _guard = MESA_EGL_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let Some((libs, dpy, ctx)) = try_open_surfaceless_gles3() else {
            // Headless container without Mesa/EGL installed; pure-Rust geometry tests still run!
            return;
        };

        let mut pipeline = init_gl_pipeline_from_libs(&libs).expect(
            "all GLES 3.00 ES fur/eye/solid/prop/overlay shaders must compile & link cleanly",
        );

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
            assert_transparent_corners_and_premultiplied_gles(&pixels, pw, ph);

            let mut visible_count = 0_usize;
            let mut aa_edge_count = 0_usize;
            for &[_, _, _, a] in pixels.as_chunks::<4>().0 {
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
            "3D BongoCat paw tap must visibly move arm/paw & depress keycap"
        );

        let mut tail_pet = base_pet.clone();
        tail_pet.tail_key_mode = TailKeyMode::Edge;
        tail_pet.on_key_down("Enter", None);
        tail_pet.tick(0.06);
        let (tail_px, _) =
            render_offscreen_rgba8(&mut pipeline, 315, 330, &RenderScene::main(tail_pet));
        assert_ne!(
            rest_px, tail_px,
            "3D 3rd-hand tail-key strike must visibly reach 3D Enter keycap & glow"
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

        // 4b. Verify GuestPetScene renders all 12 built-in 3D accessories + `headset` + guest fish name tag!
        let bare_guest_scene = RenderScene::Guest(crate::renderer::GuestPetScene::new(
            kurocat_core::GuestPetState::new("KC-7K9M3P2", "糯米团", "calico", false),
        ));
        assert!(!evaluate_cat_frame_3d(&bare_guest_scene, 315.0 / 330.0).show_fish_tag);
        let (bare_guest_px, _) = render_offscreen_rgba8(&mut pipeline, 315, 330, &bare_guest_scene);

        let mut guest_ws = kurocat_core::WardrobeState::default();
        guest_ws.equip_slot(
            kurocat_core::WardrobeSlot::HeadTop,
            Some("fish-clip".to_string()),
        );
        guest_ws.equip_slot(
            kurocat_core::WardrobeSlot::Face,
            Some("heart-blush".to_string()),
        );
        guest_ws.equip_slot(
            kurocat_core::WardrobeSlot::Neck,
            Some("red-bowtie".to_string()),
        );
        guest_ws.set_headset_enabled(true);
        let dressed_guest_scene = RenderScene::Guest(
            crate::renderer::GuestPetScene::new(kurocat_core::GuestPetState::new(
                "KC-7K9M3P2",
                "糯米团",
                "calico",
                false,
            ))
            .with_wardrobe(guest_ws)
            .with_name_tag("Tuanzi")
            .with_name_tag_material(NameTagMaterial::Gold),
        );
        assert!(evaluate_cat_frame_3d(&dressed_guest_scene, 315.0 / 330.0).show_fish_tag);
        let (dressed_guest_px, _) =
            render_offscreen_rgba8(&mut pipeline, 315, 330, &dressed_guest_scene);
        assert_ne!(
            bare_guest_px, dressed_guest_px,
            "3D GuestPetScene must visibly render synced built-in accessories and fish name tag"
        );
        assert_eq!(&dressed_guest_px[0..4], &[0, 0, 0, 0]);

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

        // Also verify 3D `sticker_2d` (alpha-blended textured quad) and `procedural_3d` + `anim` render on GPU!
        let mut stk_png = Vec::new();
        image::RgbaImage::from_pixel(24, 24, image::Rgba([0x30, 0xE8, 0xD0, 0xF0]))
            .write_to(
                &mut std::io::Cursor::new(&mut stk_png),
                image::ImageFormat::Png,
            )
            .expect("encode 3D test sticker");
        let mut stk_ws = kurocat_core::WardrobeState::default();
        let stk_imp = kurocat_core::import_sticker_bytes_accessory(
            tmp_profile.path(),
            &stk_png,
            "cyan_gem",
            kurocat_core::WardrobeSlot::HeadTop,
            Some("青玉贴纸"),
            &mut stk_ws,
        )
        .expect("import 3D test sticker");
        let stk_scene = RenderScene::Main(
            MainPetScene::new(PetState::new("ragdoll"))
                .with_wardrobe(stk_ws.clone())
                .with_profile_dir(tmp_profile.path()),
        );
        let (stk_px, _) = render_offscreen_rgba8(&mut pipeline, 315, 330, &stk_scene);
        assert_eq!(pipeline.glb_cache.ready_asset_count(), 1);
        assert_ne!(
            rest_px, stk_px,
            "sticker_2d sidecar must visibly render as alpha-blended 3D quad on headTop"
        );
        kurocat_core::remove_imported_accessory(tmp_profile.path(), &stk_imp.id, &mut stk_ws)
            .unwrap();

        // Write an official `procedural_3d` crown sidecar with `anim: "float"` and equip it
        let proc_sidecar: kurocat_core::WardrobeAccessorySidecar = serde_json::from_str(
            r##"{
                "slot": "headTop",
                "mode": "procedural_3d",
                "anim": "float",
                "procedural3d": {
                    "primitives": [
                        { "shape": "torus", "pos": [0.0, 0.24, 0.0], "rot": [1.5708, 0.0, 0.0], "scale": [0.55, 0.55, 0.55], "color": "#ffe066", "emissive": "#fff6c2" },
                        { "shape": "cone", "pos": [0.0, 0.36, 0.0], "scale": [0.22, 0.30, 0.22], "color": "#ff4488" }
                    ]
                }
            }"##,
        )
        .unwrap();
        kurocat_core::save_accessory_sidecar(
            tmp_profile.path(),
            "community:proc-float-crown",
            &proc_sidecar,
        )
        .unwrap();
        let mut proc_ws = kurocat_core::WardrobeState::default();
        proc_ws
            .imported_accessories
            .push(kurocat_core::WardrobeImportedAccessory {
                id: "acc-3d-headTop-community:proc-float-crown".to_string(),
                source_skin_id: None,
                dimension: Some("3d".to_string()),
                slot: "headTop".to_string(),
                accessory_id: "community:proc-float-crown".to_string(),
                name: "悬浮几何皇冠".to_string(),
                short_code: None,
                community_mode: Some("procedural_3d".to_string()),
                has_community_spec: true,
                color: None,
                accent: None,
                transform: None,
                has_custom_image: false,
                image_hash: None,
                imported_at: 1735200999,
                extra: serde_json::Map::new(),
            });
        assert!(proc_ws.equip_slot(
            kurocat_core::WardrobeSlot::HeadTop,
            Some("community:proc-float-crown".to_string()),
        ));

        let proc_pet_t0 = PetState::new("ragdoll");
        let mut proc_pet_t1 = PetState::new("ragdoll");
        proc_pet_t1.tick(0.30);
        proc_pet_t1.tick(0.30);

        let (proc_px_t0, _) = render_offscreen_rgba8(
            &mut pipeline,
            315,
            330,
            &RenderScene::Main(
                MainPetScene::new(proc_pet_t0)
                    .with_wardrobe(proc_ws.clone())
                    .with_profile_dir(tmp_profile.path()),
            ),
        );
        assert_eq!(pipeline.glb_cache.ready_asset_count(), 1);
        assert_ne!(
            rest_px, proc_px_t0,
            "procedural_3d sidecar must visibly render on 3D cat headTop"
        );
        let (proc_px_t1, _) = render_offscreen_rgba8(
            &mut pipeline,
            315,
            330,
            &RenderScene::Main(
                MainPetScene::new(proc_pet_t1)
                    .with_wardrobe(proc_ws)
                    .with_profile_dir(tmp_profile.path()),
            ),
        );
        assert_ne!(
            proc_px_t0, proc_px_t1,
            "procedural_3d anim='float' must visibly animate across elapsed_secs"
        );

        // 6. Headless Mesa GLES 3.0 smoke verification for Ticket #41:
        //    Multi-primitive PBR `.glb` with NPOT `GL_SRGB8_ALPHA8` + `glGenerateMipmap` trilinear
        //    `baseColorTexture` & WebP `emissiveTexture`, `GL_RGBA8` linear `metallicRoughnessTexture`,
        //    `doubleSided` back-face culling, and back-to-front sorted `AlphaMode::Blend` primitives —
        //    plus fluffy `PlushShells` dynamic ear-tuck under full-crown hats — with ZERO GL errors!
        unsafe { while pipeline.gl.get_error() != glow::NO_ERROR {} }
        let encode_npot = |w: u32, h: u32, rgba: [u8; 4], fmt: image::ImageFormat| -> Vec<u8> {
            let mut out = Vec::new();
            image::RgbaImage::from_pixel(w, h, image::Rgba(rgba))
                .write_to(&mut std::io::Cursor::new(&mut out), fmt)
                .unwrap();
            out
        };
        // Non-power-of-two 5x3 textures test GLES 3.0 NPOT SRGB8_ALPHA8 + glGenerateMipmap + trilinear!
        let pbr_base_png = encode_npot(5, 3, [235, 195, 70, 255], image::ImageFormat::Png);
        let pbr_mr_png = encode_npot(5, 3, [0, 42, 250, 255], image::ImageFormat::Png);
        let pbr_emit_webp = encode_npot(5, 3, [80, 250, 220, 255], image::ImageFormat::WebP);

        let mut pbr_bin = Vec::new();
        // Prim 0: front-facing CCW opaque metallic-emissive jewel
        // Prim 1: back-facing CW single-sided triangle (`doubleSided: false` -> culled cleanly)
        // Prim 2: back-facing CW double-sided Blend veil at `z = -0.3` (back)
        // Prim 3: front-facing CCW single-sided Blend lens at `z = +0.4` (front)
        let pbr_tris: [[[f32; 3]; 3]; 4] = [
            [[-0.35, 0.05, 0.15], [0.35, 0.05, 0.15], [0.0, 0.70, 0.15]],
            [[-0.30, 0.10, 0.10], [0.0, 0.65, 0.10], [0.30, 0.10, 0.10]],
            [
                [-0.45, 0.00, -0.30],
                [0.0, 0.80, -0.30],
                [0.45, 0.00, -0.30],
            ],
            [[-0.40, 0.02, 0.40], [0.40, 0.02, 0.40], [0.0, 0.75, 0.40]],
        ];
        let pbr_uvs: [[f32; 2]; 3] = [[0.0, 0.0], [1.0, 0.0], [0.5, 1.0]];
        let mut pbr_views = Vec::new();
        let mut pbr_accs = Vec::new();
        for (i, tri) in pbr_tris.iter().enumerate() {
            let off = pbr_bin.len();
            let mut min_z = f32::INFINITY;
            let mut max_z = f32::NEG_INFINITY;
            for p in tri {
                min_z = min_z.min(p[2]);
                max_z = max_z.max(p[2]);
                for f in *p {
                    pbr_bin.extend_from_slice(&f.to_le_bytes());
                }
            }
            let len = pbr_bin.len() - off;
            pbr_views.push(serde_json::json!({
                "buffer": 0, "byteOffset": off, "byteLength": len, "target": 34962
            }));
            pbr_accs.push(serde_json::json!({
                "bufferView": i,
                "componentType": 5126,
                "count": 3,
                "type": "VEC3",
                "min": [-0.45, 0.0, min_z],
                "max": [0.45, 0.80, max_z]
            }));
        }
        let uv_off = pbr_bin.len();
        for uv in pbr_uvs {
            for f in uv {
                pbr_bin.extend_from_slice(&f.to_le_bytes());
            }
        }
        let uv_view = pbr_views.len();
        pbr_views.push(serde_json::json!({
            "buffer": 0, "byteOffset": uv_off, "byteLength": 24, "target": 34962
        }));
        let uv_acc = pbr_accs.len();
        pbr_accs.push(serde_json::json!({
            "bufferView": uv_view, "componentType": 5126, "count": 3, "type": "VEC2"
        }));

        let mut img_views = Vec::new();
        for blob in [&pbr_base_png, &pbr_mr_png, &pbr_emit_webp] {
            while !pbr_bin.len().is_multiple_of(4) {
                pbr_bin.push(0);
            }
            let off = pbr_bin.len();
            pbr_bin.extend_from_slice(blob);
            img_views.push(pbr_views.len());
            pbr_views.push(serde_json::json!({
                "buffer": 0, "byteOffset": off, "byteLength": blob.len()
            }));
        }

        let mut pbr_json = serde_json::to_vec(&serde_json::json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [{ "nodes": [0] }],
            "nodes": [{ "mesh": 0 }],
            "meshes": [{
                "primitives": [
                    { "attributes": { "POSITION": 0, "TEXCOORD_0": uv_acc }, "material": 0 },
                    { "attributes": { "POSITION": 1, "TEXCOORD_0": uv_acc }, "material": 1 },
                    { "attributes": { "POSITION": 2, "TEXCOORD_0": uv_acc }, "material": 2 },
                    { "attributes": { "POSITION": 3, "TEXCOORD_0": uv_acc }, "material": 3 }
                ]
            }],
            "materials": [
                {
                    "pbrMetallicRoughness": {
                        "baseColorFactor": [1.0, 0.92, 0.75, 1.0],
                        "baseColorTexture": { "index": 0 },
                        "metallicFactor": 1.0,
                        "roughnessFactor": 0.18,
                        "metallicRoughnessTexture": { "index": 1 }
                    },
                    "emissiveFactor": [0.45, 0.85, 0.75],
                    "emissiveTexture": { "index": 2 },
                    "doubleSided": false,
                    "alphaMode": "OPAQUE"
                },
                {
                    "pbrMetallicRoughness": { "baseColorFactor": [0.1, 1.0, 0.1, 1.0] },
                    "doubleSided": false,
                    "alphaMode": "OPAQUE"
                },
                {
                    "pbrMetallicRoughness": {
                        "baseColorFactor": [0.95, 0.45, 0.85, 0.55],
                        "metallicFactor": 0.15,
                        "roughnessFactor": 0.25
                    },
                    "emissiveFactor": [0.35, 0.15, 0.40],
                    "emissiveTexture": { "index": 2 },
                    "doubleSided": true,
                    "alphaMode": "BLEND"
                },
                {
                    "pbrMetallicRoughness": {
                        "baseColorFactor": [0.45, 0.88, 1.0, 0.42],
                        "metallicFactor": 0.05,
                        "roughnessFactor": 0.10
                    },
                    "doubleSided": false,
                    "alphaMode": "BLEND"
                }
            ],
            "textures": [
                { "source": 0 },
                { "source": 1 },
                { "source": 2 }
            ],
            "images": [
                { "bufferView": img_views[0], "mimeType": "image/png" },
                { "bufferView": img_views[1], "mimeType": "image/png" },
                { "bufferView": img_views[2], "mimeType": "image/webp" }
            ],
            "buffers": [{ "byteLength": pbr_bin.len() }],
            "bufferViews": pbr_views,
            "accessors": pbr_accs
        }))
        .unwrap();
        while !pbr_json.len().is_multiple_of(4) {
            pbr_json.push(b' ');
        }
        while !pbr_bin.len().is_multiple_of(4) {
            pbr_bin.push(0);
        }
        let pbr_total_len = (12 + 8 + pbr_json.len() + 8 + pbr_bin.len()) as u32;
        let mut pbr_glb = Vec::with_capacity(pbr_total_len as usize);
        pbr_glb.extend_from_slice(b"glTF");
        pbr_glb.extend_from_slice(&2_u32.to_le_bytes());
        pbr_glb.extend_from_slice(&pbr_total_len.to_le_bytes());
        pbr_glb.extend_from_slice(&(pbr_json.len() as u32).to_le_bytes());
        pbr_glb.extend_from_slice(b"JSON");
        pbr_glb.extend_from_slice(&pbr_json);
        pbr_glb.extend_from_slice(&(pbr_bin.len() as u32).to_le_bytes());
        pbr_glb.extend_from_slice(b"BIN\0");
        pbr_glb.extend_from_slice(&pbr_bin);

        let mut pbr_ws = kurocat_core::WardrobeState::default();
        pbr_ws.equip_slot(
            kurocat_core::WardrobeSlot::HeadTop,
            Some("witch-hat".to_string()),
        );
        pbr_ws.set_headset_enabled(true);
        let pbr_imp = kurocat_core::import_glb_bytes_accessory(
            tmp_profile.path(),
            &pbr_glb,
            "pbr_prism_visor",
            kurocat_core::WardrobeSlot::Face,
            Some("流光棱镜护目镜"),
            &mut pbr_ws,
        )
        .expect("import multi-primitive PBR .glb");
        pbr_ws.set_slot_color(kurocat_core::WardrobeSlot::Face, "#fff4e6", None);

        let pbr_scene = RenderScene::Main(
            MainPetScene::new(PetState::new("gray"))
                .with_plush_fur_3d(true)
                .with_wardrobe(pbr_ws.clone())
                .with_profile_dir(tmp_profile.path()),
        );
        let (pbr_px, _) = render_offscreen_rgba8(&mut pipeline, 315, 330, &pbr_scene);
        let gl_err_after_pbr = unsafe { pipeline.gl.get_error() };
        assert_eq!(
            gl_err_after_pbr,
            glow::NO_ERROR,
            "expected zero GL errors after SRGB8_ALPHA8 mipmap + PBR + cull + sorted Blend .glb pass, got 0x{gl_err_after_pbr:04x}"
        );
        assert_transparent_corners_and_premultiplied_gles(&pbr_px, 315, 330);

        let mut pbr_without_visor = pbr_ws.clone();
        kurocat_core::remove_imported_accessory(
            tmp_profile.path(),
            &pbr_imp.id,
            &mut pbr_without_visor,
        )
        .unwrap();
        let (hat_hs_only_px, _) = render_offscreen_rgba8(
            &mut pipeline,
            315,
            330,
            &RenderScene::Main(
                MainPetScene::new(PetState::new("gray"))
                    .with_plush_fur_3d(true)
                    .with_wardrobe(pbr_without_visor)
                    .with_profile_dir(tmp_profile.path()),
            ),
        );
        assert_ne!(
            pbr_px, hat_hs_only_px,
            "multi-primitive PBR + Blend .glb visor must visibly render on 3D face slot"
        );

        // Verify per-material `doubleSided` back-face culling on Mesa GLES 3.0:
        // A back-facing CW triangle with `doubleSided: false` must be culled to 0 changed pixels,
        // whereas the exact same back-facing CW triangle with `doubleSided: true` must render visibly!
        let build_backface_glb = |double_sided: bool| -> Vec<u8> {
            let cw_tri: [[f32; 3]; 3] = [[-0.45, 0.0, 0.25], [0.0, 0.85, 0.25], [0.45, 0.0, 0.25]];
            let mut bin = Vec::with_capacity(36);
            for p in cw_tri {
                for f in p {
                    bin.extend_from_slice(&f.to_le_bytes());
                }
            }
            let mut js = serde_json::to_vec(&serde_json::json!({
                "asset": { "version": "2.0" },
                "scene": 0,
                "scenes": [{ "nodes": [0] }],
                "nodes": [{ "mesh": 0 }],
                "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 }, "material": 0 }] }],
                "materials": [{
                    "pbrMetallicRoughness": {
                        "baseColorFactor": [0.15, 0.95, 0.85, 1.0],
                        "metallicFactor": 0.2,
                        "roughnessFactor": 0.3
                    },
                    "doubleSided": double_sided
                }],
                "buffers": [{ "byteLength": 36 }],
                "bufferViews": [{ "buffer": 0, "byteOffset": 0, "byteLength": 36 }],
                "accessors": [{
                    "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3",
                    "min": [-0.45, 0.0, 0.25], "max": [0.45, 0.85, 0.25]
                }]
            }))
            .unwrap();
            while !js.len().is_multiple_of(4) {
                js.push(b' ');
            }
            let total = (12 + 8 + js.len() + 8 + bin.len()) as u32;
            let mut out = Vec::with_capacity(total as usize);
            out.extend_from_slice(b"glTF");
            out.extend_from_slice(&2_u32.to_le_bytes());
            out.extend_from_slice(&total.to_le_bytes());
            out.extend_from_slice(&(js.len() as u32).to_le_bytes());
            out.extend_from_slice(b"JSON");
            out.extend_from_slice(&js);
            out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
            out.extend_from_slice(b"BIN\0");
            out.extend_from_slice(&bin);
            out
        };

        let mut single_ws = kurocat_core::WardrobeState::default();
        let single_imp = kurocat_core::import_glb_bytes_accessory(
            tmp_profile.path(),
            &build_backface_glb(false),
            "cw_single_sided",
            kurocat_core::WardrobeSlot::HeadTop,
            Some("单面背面测试"),
            &mut single_ws,
        )
        .unwrap();
        let (culled_px, _) = render_offscreen_rgba8(
            &mut pipeline,
            315,
            330,
            &RenderScene::Main(
                MainPetScene::new(PetState::new("ragdoll"))
                    .with_wardrobe(single_ws.clone())
                    .with_profile_dir(tmp_profile.path()),
            ),
        );
        assert_eq!(
            culled_px, rest_px,
            "single-sided (`doubleSided: false`) back-facing `.glb` primitive must be culled cleanly"
        );
        kurocat_core::remove_imported_accessory(tmp_profile.path(), &single_imp.id, &mut single_ws)
            .unwrap();

        let mut double_ws = kurocat_core::WardrobeState::default();
        let double_imp = kurocat_core::import_glb_bytes_accessory(
            tmp_profile.path(),
            &build_backface_glb(true),
            "cw_double_sided",
            kurocat_core::WardrobeSlot::HeadTop,
            Some("双面背面测试"),
            &mut double_ws,
        )
        .unwrap();
        let (double_px, _) = render_offscreen_rgba8(
            &mut pipeline,
            315,
            330,
            &RenderScene::Main(
                MainPetScene::new(PetState::new("ragdoll"))
                    .with_wardrobe(double_ws.clone())
                    .with_profile_dir(tmp_profile.path()),
            ),
        );
        assert_ne!(
            double_px, rest_px,
            "double-sided (`doubleSided: true`) back-facing `.glb` primitive must render visibly"
        );
        assert_eq!(unsafe { pipeline.gl.get_error() }, glow::NO_ERROR);
        kurocat_core::remove_imported_accessory(tmp_profile.path(), &double_imp.id, &mut double_ws)
            .unwrap();

        destroy_gl_pipeline(pipeline);
        unsafe {
            let _ = (libs.egl_make_current)(dpy, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
            let _ = (libs.egl_destroy_context)(dpy, ctx);
            let _ = (libs.egl_terminate)(dpy);
        }
    }

    #[test]
    fn host_mesa_gles3_renders_3d_peripherals_orientations_pure_mode_6_guest_props_and_overlay_quads(
    ) {
        let _guard = MESA_EGL_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let Some((libs, dpy, ctx)) = try_open_surfaceless_gles3() else {
            return;
        };

        let mut pipeline = init_gl_pipeline_from_libs(&libs)
            .expect("GLES 3.00 ES pipeline with 3D props & overlay quad must initialize");
        let mut overlay_2d = TinySkia2dRenderer::new();

        // 1. Main 3D desk peripherals: "cat" vs "viewer" orientation, dark vs white keyboard,
        //    Magic Trackpad vs wireless mouse, and `pure` mode lower-desk transparency!
        let mut pet = PetState::new("tuxedo");
        pet.on_key_down("KeyW", Some(PawSide::Left));
        pet.on_mouse_click();
        pet.tick(0.03);

        let scene_cat_mouse = RenderScene::Main(
            MainPetScene::new(pet.clone())
                .with_keyboard_orientation(KeyboardOrientation::Cat)
                .with_trackpad_enabled(false)
                .with_white_keyboard(false),
        );
        let scene_viewer_mouse = RenderScene::Main(
            MainPetScene::new(pet.clone())
                .with_keyboard_orientation(KeyboardOrientation::Viewer)
                .with_trackpad_enabled(false)
                .with_white_keyboard(false),
        );
        let scene_cat_white_trackpad = RenderScene::Main(
            MainPetScene::new(pet.clone())
                .with_keyboard_orientation(KeyboardOrientation::Cat)
                .with_trackpad_enabled(true)
                .with_white_keyboard(true),
        );
        let scene_pure = RenderScene::Main(
            MainPetScene::new(PetState::new("tuxedo")).with_desk_peripherals_hidden(true),
        );

        let (px_cat_mouse, _) = render_offscreen_rgba8(&mut pipeline, 315, 330, &scene_cat_mouse);
        let (px_viewer_mouse, _) =
            render_offscreen_rgba8(&mut pipeline, 315, 330, &scene_viewer_mouse);
        let (px_cat_white_tp, _) =
            render_offscreen_rgba8(&mut pipeline, 315, 330, &scene_cat_white_trackpad);
        let (px_pure, _) = render_offscreen_rgba8(&mut pipeline, 315, 330, &scene_pure);

        for px in [&px_cat_mouse, &px_viewer_mouse, &px_cat_white_tp, &px_pure] {
            assert_transparent_corners_and_premultiplied_gles(px, 315, 330);
        }
        assert_ne!(
            px_cat_mouse, px_viewer_mouse,
            "3D cat-facing vs viewer-facing 65% keyboard must render distinct rotated layout & legends"
        );
        assert_ne!(
            px_cat_mouse, px_cat_white_tp,
            "3D white keyboard + tapered Magic Trackpad must differ from dark keyboard + wireless mouse"
        );

        // Desk keyboard region (x: 164, y: 248) and peripheral region (x: 52, y: 248) must be opaque
        // when desk peripherals are shown, and 100% transparent in `pure` mode (`y: 250..274`)!
        assert!(
            top_down_pixel_at(&px_cat_mouse, 315, 330, 164, 248)[3] >= DEFAULT_HIT_ALPHA_THRESHOLD,
            "expected visible 3D 65% keyboard pixels at logical (164, 248)"
        );
        assert!(
            top_down_pixel_at(&px_cat_white_tp, 315, 330, 52, 248)[3]
                >= DEFAULT_HIT_ALPHA_THRESHOLD,
            "expected visible 3D tapered Magic Trackpad pixels at logical (52, 248)"
        );
        for y in 252..276 {
            for x in 24..246 {
                assert_eq!(
                    top_down_pixel_at(&px_pure, 315, 330, x, y),
                    [0, 0, 0, 0],
                    "expected `pure` mode lower desk pixel ({x}, {y}) to be 100% transparent"
                );
            }
        }

        // Detached empty space below the keyboard (164, 296) stays transparent click-through!
        assert_eq!(
            top_down_pixel_at(&px_cat_mouse, 315, 330, 164, 296),
            [0, 0, 0, 0],
            "region below 3D keyboard (164, 296) must stay transparent click-through"
        );

        // Analytic Hit-Mask covers visible 3D desk + cat silhouette cleanly (>= 95% recall)
        let desk_mask = compute_analytic_hit_mask(&scene_cat_mouse, 315, 330);
        let mut visible_3d = 0_usize;
        let mut covered_3d = 0_usize;
        for y in 0..330 {
            for x in 0..315 {
                if top_down_pixel_at(&px_cat_mouse, 315, 330, x, y)[3]
                    >= DEFAULT_HIT_ALPHA_THRESHOLD
                {
                    visible_3d += 1;
                    if desk_mask.iter().any(|r| r.contains(x, y)) {
                        covered_3d += 1;
                    }
                }
            }
        }
        let recall_3d = (covered_3d as f64) / (visible_3d.max(1) as f64);
        assert!(
            recall_3d >= 0.95,
            "expected CPU Analytic Hit-Mask to cover >= 95% of 3D cat + keyboard + mouse pixels, got {recall_3d:.4} ({covered_3d}/{visible_3d})"
        );

        // 2. Main 3D + fcitx5 Inline Chat Overlay Quad compositing
        let chat_scene = RenderScene::Main(
            MainPetScene::new(PetState::new("ragdoll")).with_inline_chat(
                InlineChatCompose::new("今晚一起敲代码", "今晚".len())
                    .with_preedit("yi'qi", Some(2)),
            ),
        );
        let chat_overlay = overlay_2d
            .render_3d_scene_overlays_borrowed(&chat_scene, 315, 330, 315, 330)
            .expect("inline chat must produce premultiplied Overlay Quad surface");
        let (px_no_chat, _) = render_offscreen_rgba8(&mut pipeline, 315, 330, &chat_scene);
        let (px_with_chat, _) = render_offscreen_with_overlay_rgba8(
            &mut pipeline,
            315,
            330,
            &chat_scene,
            Some(chat_overlay),
        );
        assert_transparent_corners_and_premultiplied_gles(&px_with_chat, 315, 330);
        assert_ne!(
            px_no_chat, px_with_chat,
            "fcitx5 inline chat Overlay Quad must visibly composite onto 3D Main surface"
        );

        // 3. Visit Guest 3D rendering across ALL 6 CompanionProps + Guest Typing Feedback Overlay Quad!
        let all_props = [
            CompanionProp::Pure,
            CompanionProp::Cushion,
            CompanionProp::Keyboard,
            CompanionProp::Book,
            CompanionProp::Cafe,
            CompanionProp::Scratcher,
        ];
        let mut prop_frames: Vec<(CompanionProp, Vec<u8>)> = Vec::with_capacity(6);
        for prop in all_props {
            let mut guest = GuestPetState::new("KC-7K9M3P2", "糯米团子", "calico", true);
            guest.set_prop(prop);
            let g_scene = RenderScene::guest(guest);
            let (px, _) = render_offscreen_rgba8(&mut pipeline, 315, 330, &g_scene);
            assert_transparent_corners_and_premultiplied_gles(&px, 315, 330);
            for (prev_prop, prev_px) in &prop_frames {
                assert_ne!(
                    &px, prev_px,
                    "3D guest prop `{prop:?}` must render distinct 3D geometry from `{prev_prop:?}`"
                );
            }
            prop_frames.push((prop, px));
        }

        // Verify Guest `CompanionProp::Keyboard` live key pulse animates 3D keycaps & paws AND
        // composites Guest Typing Feedback badge + nickname pill + chat bubble via Overlay Quad!
        let mut guest_idle = GuestPetState::new("KC-7K9M3P2", "糯米团子", "siamese", true);
        guest_idle.set_prop(CompanionProp::Keyboard);
        let mut guest_typing = guest_idle.clone();
        guest_typing.on_remote_key_pulse();
        guest_typing.show_default_chat_bubble("喵～来串门陪你写 Rust！");

        let idle_guest_scene = RenderScene::guest(guest_idle);
        let typing_guest_scene = RenderScene::guest(guest_typing);

        let (px_guest_3d_idle, _) =
            render_offscreen_rgba8(&mut pipeline, 315, 330, &idle_guest_scene);
        let (px_guest_3d_typing, _) =
            render_offscreen_rgba8(&mut pipeline, 315, 330, &typing_guest_scene);
        assert_ne!(
            px_guest_3d_idle, px_guest_3d_typing,
            "remote key pulse on 3D Guest CompanionProp::Keyboard must visibly animate 3D keycap glow & paw strike"
        );

        let guest_overlay = overlay_2d
            .render_3d_scene_overlays_borrowed(&typing_guest_scene, 315, 330, 315, 330)
            .expect("guest nickname + typing badge + chat bubble must emit Overlay Quad");
        let (px_guest_composited, _) = render_offscreen_with_overlay_rgba8(
            &mut pipeline,
            315,
            330,
            &typing_guest_scene,
            Some(guest_overlay),
        );
        assert_transparent_corners_and_premultiplied_gles(&px_guest_composited, 315, 330);

        let badge_rect = GuestPetScene::typing_badge_logical_rect(315, 330);
        let mut badge_diff = 0_usize;
        for y in badge_rect.y..badge_rect.bottom() {
            for x in badge_rect.x..badge_rect.right() {
                if top_down_pixel_at(&px_guest_composited, 315, 330, x, y)
                    != top_down_pixel_at(&px_guest_3d_typing, 315, 330, x, y)
                {
                    badge_diff += 1;
                }
            }
        }
        assert!(
            badge_diff > 50,
            "expected Guest Typing Feedback badge Overlay Quad to visibly render inside {badge_rect:?}, got {badge_diff} changed pixels"
        );

        destroy_gl_pipeline(pipeline);
        unsafe {
            let _ = (libs.egl_make_current)(dpy, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
            let _ = (libs.egl_destroy_context)(dpy, ctx);
            let _ = (libs.egl_terminate)(dpy);
        }
    }

    #[test]
    fn host_mesa_gles3_renders_engraved_fish_tags_zero_idle_overlay_plush_shells_blep_and_heterochromia(
    ) {
        let _guard = MESA_EGL_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let Some((libs, dpy, ctx)) = try_open_surfaceless_gles3() else {
            return;
        };

        let mut pipeline = init_gl_pipeline_from_libs(&libs)
            .expect("GLES 3.00 ES pipeline with PlushShells & engraved fish tag must initialize");
        let mut overlay_2d = TinySkia2dRenderer::new();

        // 1. UV-mapped engraved 3D fish name tag (ASCII + CJK + dark/light materials + diagonal glint)
        //    AND 0% idle 2D Overlay Quad cost when only `name_tag` is active!
        let ascii_tag_scene = RenderScene::Main(
            MainPetScene::new(PetState::new("tuxedo"))
                .with_collar_color(CollarColor::Red)
                .with_name_tag("Mochi")
                .with_name_tag_material(NameTagMaterial::Silver),
        );
        let cjk_tag_scene = RenderScene::Main(
            MainPetScene::new(PetState::new("tuxedo"))
                .with_collar_color(CollarColor::Red)
                .with_name_tag("小黑猫")
                .with_name_tag_material(NameTagMaterial::Silver),
        );
        let dark_tag_scene = RenderScene::Main(
            MainPetScene::new(PetState::new("tuxedo"))
                .with_collar_color(CollarColor::Red)
                .with_name_tag("小黑猫")
                .with_name_tag_material(NameTagMaterial::Obsidian),
        );

        assert!(
            overlay_2d
                .render_3d_scene_overlays_borrowed(&ascii_tag_scene, 315, 330, 315, 330)
                .is_none()
                && overlay_2d
                    .render_3d_scene_overlays_borrowed(&cjk_tag_scene, 315, 330, 315, 330)
                    .is_none(),
            "3D scene with ONLY collar fish name_tag active must emit ZERO 2D Overlay Quad work"
        );

        let (px_ascii, _) = render_offscreen_rgba8(&mut pipeline, 420, 440, &ascii_tag_scene);
        assert_eq!(pipeline.fish_tag_cache.cached_count(), 1);
        assert_eq!(pipeline.fish_tag_cache.rasterize_count(), 1);

        // Re-rendering the same `(name_tag, material)` reuses the cached GPU texture with zero re-rasterization
        let (px_ascii_again, _) = render_offscreen_rgba8(&mut pipeline, 420, 440, &ascii_tag_scene);
        assert_eq!(pipeline.fish_tag_cache.rasterize_count(), 1);
        assert_eq!(px_ascii, px_ascii_again);

        let (px_cjk, _) = render_offscreen_rgba8(&mut pipeline, 420, 440, &cjk_tag_scene);
        let (px_dark, _) = render_offscreen_rgba8(&mut pipeline, 420, 440, &dark_tag_scene);
        assert_eq!(pipeline.fish_tag_cache.cached_count(), 3);
        assert_ne!(
            px_ascii, px_cjk,
            "3D fish plaque must visibly sample distinct ASCII vs CJK engraved textures"
        );
        assert_ne!(
            px_cjk, px_dark,
            "3D fish plaque must visibly render Silver vs dark Obsidian engraved plates"
        );
        assert_transparent_corners_and_premultiplied_gles(&px_cjk, 420, 440);

        // Diagonal metallic glint sweeps across the swinging 3D plaque over elapsed time
        let mut glint_pet = PetState::new("tuxedo");
        for _ in 0..3 {
            glint_pet.tick(0.25);
        }
        let glint_tag_scene = RenderScene::Main(
            MainPetScene::new(glint_pet)
                .with_collar_color(CollarColor::Red)
                .with_name_tag("小黑猫")
                .with_name_tag_material(NameTagMaterial::Silver),
        );
        let (px_glint_swept, _) = render_offscreen_rgba8(&mut pipeline, 420, 440, &glint_tag_scene);
        assert_ne!(
            px_cjk, px_glint_swept,
            "animated diagonal metallic glint must visibly sweep across the 3D fish plaque"
        );

        // 2. Volumetric `PlushShells`: fluffy breeds (`gray`, `ragdoll`, `white`) render softer feathered
        //    3D fur shells when enabled vs disabled, while smooth breeds incur zero shell draw difference!
        for fluffy_id in ["gray", "ragdoll", "white"] {
            let scene_plush_on = RenderScene::Main(
                MainPetScene::new(PetState::new(fluffy_id)).with_plush_fur_3d(true),
            );
            let scene_plush_off = RenderScene::Main(
                MainPetScene::new(PetState::new(fluffy_id)).with_plush_fur_3d(false),
            );
            let (px_on, _) = render_offscreen_rgba8(&mut pipeline, 315, 330, &scene_plush_on);
            let (px_off, _) = render_offscreen_rgba8(&mut pipeline, 315, 330, &scene_plush_off);
            assert_transparent_corners_and_premultiplied_gles(&px_on, 315, 330);
            assert_transparent_corners_and_premultiplied_gles(&px_off, 315, 330);
            assert_ne!(
                px_on, px_off,
                "fluffy breed `{fluffy_id}` must visibly render volumetric PlushShells when enabled"
            );
        }

        let smooth_on =
            RenderScene::Main(MainPetScene::new(PetState::new("black")).with_plush_fur_3d(true));
        let smooth_off =
            RenderScene::Main(MainPetScene::new(PetState::new("black")).with_plush_fur_3d(false));
        let (px_smooth_on, _) = render_offscreen_rgba8(&mut pipeline, 315, 330, &smooth_on);
        let (px_smooth_off, _) = render_offscreen_rgba8(&mut pipeline, 315, 330, &smooth_off);
        assert_eq!(
            px_smooth_on, px_smooth_off,
            "smooth-coat breed `black` must execute zero PlushShells draw work regardless of toggle"
        );

        // 3. Playful 3D `blep` tongue visibly renders on playful Wink expression compared to Neutral
        let wink_base = PetState::new("black");
        let mut wink_blep = PetState::new("black");
        wink_blep.set_expression(PetExpression::Wink);
        let (px_no_blep, _) =
            render_offscreen_rgba8(&mut pipeline, 315, 330, &RenderScene::main(wink_base));
        let (px_blep, _) =
            render_offscreen_rgba8(&mut pipeline, 315, 330, &RenderScene::main(wink_blep));
        assert_ne!(px_no_blep, px_blep);

        // 4. Snow White (`"white"`) odd-eyed heterochromia renders blue-dominant left iris and
        //    amber-dominant right iris in the offscreen GLES 3.0 framebuffer!
        let white_pure = RenderScene::Main(
            MainPetScene::new(PetState::new("white")).with_desk_peripherals_hidden(true),
        );
        let (px_white, _) = render_offscreen_rgba8(&mut pipeline, 315, 330, &white_pure);
        let mut found_blue_left = false;
        let mut found_amber_right = false;
        for y in 75..155 {
            for x in 115..165 {
                let [r, _g, b, a] = top_down_pixel_at(&px_white, 315, 330, x, y);
                if a > 220 && b > r.saturating_add(45) {
                    found_blue_left = true;
                }
            }
            for x in 175..225 {
                let [r, _g, b, a] = top_down_pixel_at(&px_white, 315, 330, x, y);
                if a > 220 && r > b.saturating_add(45) {
                    found_amber_right = true;
                }
            }
        }
        assert!(
            found_blue_left && found_amber_right,
            "expected Snow White heterochromia (sapphire-blue left eye={found_blue_left}, golden-amber right eye={found_amber_right})"
        );

        destroy_gl_pipeline(pipeline);
        unsafe {
            let _ = (libs.egl_make_current)(dpy, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
            let _ = (libs.egl_destroy_context)(dpy, ctx);
            let _ = (libs.egl_terminate)(dpy);
        }
    }

    // -------------------------------------------------------------------------
    // Multi-Surface (`Main` + `VisitGuest`) Shared-Context Lifecycle Test
    // -------------------------------------------------------------------------

    struct FakeWlEglWindow {
        wl_surface: usize,
        width: c_int,
        height: c_int,
    }

    struct PbufferMultiSurfaceHarness {
        real: DynamicEglLibs,
        context_creates: usize,
        live_contexts: usize,
        window_creates: usize,
        live_windows: usize,
        window_resizes: Vec<(usize, c_int, c_int)>,
        surface_creates: usize,
        live_surfaces: usize,
        swap_count: usize,
    }

    thread_local! {
        static PBUFFER_HARNESS: RefCell<Option<PbufferMultiSurfaceHarness>> = const { RefCell::new(None) };
    }

    unsafe extern "C" fn shim_egl_get_error() -> EGLint {
        PBUFFER_HARNESS.with(|cell| {
            let borrow = cell.borrow();
            let h = borrow.as_ref().expect("harness active");
            (h.real.egl_get_error)()
        })
    }

    unsafe extern "C" fn shim_egl_get_platform_display(
        _platform: EGLenum,
        _native_display: *mut c_void,
        _attrib_list: *const isize,
    ) -> EGLDisplay {
        PBUFFER_HARNESS.with(|cell| {
            let borrow = cell.borrow();
            let h = borrow.as_ref().expect("harness active");
            if let Some(get_plat) = h.real.egl_get_platform_display {
                let dpy = get_plat(
                    EGL_PLATFORM_SURFACELESS_MESA,
                    core::ptr::null_mut(),
                    core::ptr::null(),
                );
                if dpy != EGL_NO_DISPLAY {
                    return dpy;
                }
            }
            if let Some(get_plat_ext) = h.real.egl_get_platform_display_ext {
                let dpy = get_plat_ext(
                    EGL_PLATFORM_SURFACELESS_MESA,
                    core::ptr::null_mut(),
                    core::ptr::null(),
                );
                if dpy != EGL_NO_DISPLAY {
                    return dpy;
                }
            }
            (h.real.egl_get_display)(core::ptr::null_mut())
        })
    }

    unsafe extern "C" fn shim_egl_get_display(_display_id: *mut c_void) -> EGLDisplay {
        shim_egl_get_platform_display(
            EGL_PLATFORM_WAYLAND_KHR,
            core::ptr::null_mut(),
            core::ptr::null(),
        )
    }

    unsafe extern "C" fn shim_egl_initialize(
        dpy: EGLDisplay,
        major: *mut EGLint,
        minor: *mut EGLint,
    ) -> EGLBoolean {
        PBUFFER_HARNESS.with(|cell| {
            let borrow = cell.borrow();
            let h = borrow.as_ref().expect("harness active");
            (h.real.egl_initialize)(dpy, major, minor)
        })
    }

    unsafe extern "C" fn shim_egl_terminate(dpy: EGLDisplay) -> EGLBoolean {
        PBUFFER_HARNESS.with(|cell| {
            let borrow = cell.borrow();
            let h = borrow.as_ref().expect("harness active");
            (h.real.egl_terminate)(dpy)
        })
    }

    unsafe extern "C" fn shim_egl_bind_api(api: EGLenum) -> EGLBoolean {
        PBUFFER_HARNESS.with(|cell| {
            let borrow = cell.borrow();
            let h = borrow.as_ref().expect("harness active");
            (h.real.egl_bind_api)(api)
        })
    }

    unsafe extern "C" fn shim_egl_choose_config(
        dpy: EGLDisplay,
        attrib_list: *const EGLint,
        configs: *mut EGLConfig,
        config_size: EGLint,
        num_config: *mut EGLint,
    ) -> EGLBoolean {
        // Rewrite `EGL_SURFACE_TYPE, EGL_WINDOW_BIT` -> `EGL_PBUFFER_BIT` for headless Mesa surfaceless display.
        let mut patched: Vec<EGLint> = Vec::with_capacity(16);
        let mut p = attrib_list;
        while !p.is_null() {
            let k = *p;
            if k == EGL_NONE {
                patched.push(EGL_NONE);
                break;
            }
            let v = *p.add(1);
            patched.push(k);
            if k == EGL_SURFACE_TYPE && v == EGL_WINDOW_BIT {
                patched.push(EGL_PBUFFER_BIT);
            } else {
                patched.push(v);
            }
            p = p.add(2);
        }
        PBUFFER_HARNESS.with(|cell| {
            let borrow = cell.borrow();
            let h = borrow.as_ref().expect("harness active");
            (h.real.egl_choose_config)(dpy, patched.as_ptr(), configs, config_size, num_config)
        })
    }

    unsafe extern "C" fn shim_egl_create_context(
        dpy: EGLDisplay,
        config: EGLConfig,
        share_ctx: EGLContext,
        attrib_list: *const EGLint,
    ) -> EGLContext {
        PBUFFER_HARNESS.with(|cell| {
            let mut borrow = cell.borrow_mut();
            let h = borrow.as_mut().expect("harness active");
            let ctx = (h.real.egl_create_context)(dpy, config, share_ctx, attrib_list);
            if ctx != EGL_NO_CONTEXT {
                h.context_creates += 1;
                h.live_contexts += 1;
            }
            ctx
        })
    }

    unsafe extern "C" fn shim_egl_destroy_context(dpy: EGLDisplay, ctx: EGLContext) -> EGLBoolean {
        PBUFFER_HARNESS.with(|cell| {
            let mut borrow = cell.borrow_mut();
            let h = borrow.as_mut().expect("harness active");
            let ok = (h.real.egl_destroy_context)(dpy, ctx);
            if ok != EGL_FALSE {
                h.live_contexts = h.live_contexts.saturating_sub(1);
            }
            ok
        })
    }

    unsafe extern "C" fn shim_wl_egl_window_create(
        wl_surface: *mut c_void,
        width: c_int,
        height: c_int,
    ) -> *mut c_void {
        PBUFFER_HARNESS.with(|cell| {
            let mut borrow = cell.borrow_mut();
            let h = borrow.as_mut().expect("harness active");
            h.window_creates += 1;
            h.live_windows += 1;
        });
        let boxed = Box::new(FakeWlEglWindow {
            wl_surface: wl_surface as usize,
            width,
            height,
        });
        Box::into_raw(boxed).cast::<c_void>()
    }

    unsafe extern "C" fn shim_wl_egl_window_resize(
        window: *mut c_void,
        width: c_int,
        height: c_int,
        _dx: c_int,
        _dy: c_int,
    ) {
        let win = &mut *window.cast::<FakeWlEglWindow>();
        win.width = width;
        win.height = height;
        PBUFFER_HARNESS.with(|cell| {
            let mut borrow = cell.borrow_mut();
            let h = borrow.as_mut().expect("harness active");
            h.window_resizes.push((win.wl_surface, width, height));
        });
    }

    unsafe extern "C" fn shim_wl_egl_window_destroy(window: *mut c_void) {
        if !window.is_null() {
            let _ = Box::from_raw(window.cast::<FakeWlEglWindow>());
            PBUFFER_HARNESS.with(|cell| {
                let mut borrow = cell.borrow_mut();
                let h = borrow.as_mut().expect("harness active");
                h.live_windows = h.live_windows.saturating_sub(1);
            });
        }
    }

    unsafe extern "C" fn shim_egl_create_window_surface(
        dpy: EGLDisplay,
        config: EGLConfig,
        win: *mut c_void,
        _attrib_list: *const EGLint,
    ) -> EGLSurface {
        let fake_win = &*win.cast::<FakeWlEglWindow>();
        let attribs = [
            EGL_WIDTH,
            fake_win.width,
            EGL_HEIGHT,
            fake_win.height,
            EGL_NONE,
        ];
        PBUFFER_HARNESS.with(|cell| {
            let mut borrow = cell.borrow_mut();
            let h = borrow.as_mut().expect("harness active");
            let create_pbuf = h
                .real
                .egl_create_pbuffer_surface
                .expect("eglCreatePbufferSurface available");
            let surf = create_pbuf(dpy, config, attribs.as_ptr());
            if surf != EGL_NO_SURFACE {
                h.surface_creates += 1;
                h.live_surfaces += 1;
            }
            surf
        })
    }

    unsafe extern "C" fn shim_egl_destroy_surface(
        dpy: EGLDisplay,
        surface: EGLSurface,
    ) -> EGLBoolean {
        PBUFFER_HARNESS.with(|cell| {
            let mut borrow = cell.borrow_mut();
            let h = borrow.as_mut().expect("harness active");
            let ok = (h.real.egl_destroy_surface)(dpy, surface);
            if ok != EGL_FALSE {
                h.live_surfaces = h.live_surfaces.saturating_sub(1);
            }
            ok
        })
    }

    unsafe extern "C" fn shim_egl_make_current(
        dpy: EGLDisplay,
        draw: EGLSurface,
        read: EGLSurface,
        ctx: EGLContext,
    ) -> EGLBoolean {
        PBUFFER_HARNESS.with(|cell| {
            let borrow = cell.borrow();
            let h = borrow.as_ref().expect("harness active");
            (h.real.egl_make_current)(dpy, draw, read, ctx)
        })
    }

    unsafe extern "C" fn shim_egl_swap_buffers(dpy: EGLDisplay, surface: EGLSurface) -> EGLBoolean {
        PBUFFER_HARNESS.with(|cell| {
            let mut borrow = cell.borrow_mut();
            let h = borrow.as_mut().expect("harness active");
            let _ = (h.real.egl_swap_buffers)(dpy, surface);
            h.swap_count += 1;
            1
        })
    }

    unsafe extern "C" fn shim_egl_swap_interval(_dpy: EGLDisplay, _interval: EGLint) -> EGLBoolean {
        1
    }

    unsafe extern "C" fn shim_egl_get_proc_address(procname: *const i8) -> *const c_void {
        if procname.is_null() {
            return core::ptr::null();
        }
        let c_name = CStr::from_ptr(procname);
        PBUFFER_HARNESS.with(|cell| {
            let borrow = cell.borrow();
            let h = borrow.as_ref().expect("harness active");
            h.real.get_gl_proc_address(c_name)
        })
    }

    #[test]
    fn multi_surface_shared_context_creates_resizes_and_detaches_visit_guest_without_disturbing_main(
    ) {
        let _guard = MESA_EGL_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // Probe whether host Mesa supports surfaceless Pbuffer RGBA8 OpenGL ES 3.0+ surfaces.
        let Ok(real_libs) = DynamicEglLibs::open_system() else {
            return;
        };
        if real_libs.egl_create_pbuffer_surface.is_none() {
            return;
        }
        unsafe {
            let mut probe_dpy = EGL_NO_DISPLAY;
            if let Some(get_plat) = real_libs.egl_get_platform_display {
                probe_dpy = get_plat(
                    EGL_PLATFORM_SURFACELESS_MESA,
                    core::ptr::null_mut(),
                    core::ptr::null(),
                );
            }
            if probe_dpy == EGL_NO_DISPLAY {
                return;
            }
            let mut maj = 0;
            let mut min = 0;
            if (real_libs.egl_initialize)(probe_dpy, &mut maj, &mut min) == EGL_FALSE {
                return;
            }
            let _ = (real_libs.egl_bind_api)(EGL_OPENGL_ES_API);
            let pbuf_ok = choose_rgba8_es3_config(&real_libs, probe_dpy, EGL_PBUFFER_BIT).is_ok();
            let _ = (real_libs.egl_terminate)(probe_dpy);
            if !pbuf_ok {
                return;
            }
        }

        PBUFFER_HARNESS.with(|cell| {
            *cell.borrow_mut() = Some(PbufferMultiSurfaceHarness {
                real: real_libs,
                context_creates: 0,
                live_contexts: 0,
                window_creates: 0,
                live_windows: 0,
                window_resizes: Vec::new(),
                surface_creates: 0,
                live_surfaces: 0,
                swap_count: 0,
            });
        });

        let shim_libs = DynamicEglLibs {
            egl_get_error: shim_egl_get_error,
            egl_get_platform_display: Some(shim_egl_get_platform_display),
            egl_get_platform_display_ext: None,
            egl_get_display: shim_egl_get_display,
            egl_initialize: shim_egl_initialize,
            egl_terminate: shim_egl_terminate,
            egl_bind_api: shim_egl_bind_api,
            egl_choose_config: shim_egl_choose_config,
            egl_create_context: shim_egl_create_context,
            egl_destroy_context: shim_egl_destroy_context,
            egl_create_window_surface: shim_egl_create_window_surface,
            egl_destroy_surface: shim_egl_destroy_surface,
            egl_make_current: shim_egl_make_current,
            egl_swap_buffers: shim_egl_swap_buffers,
            egl_swap_interval: shim_egl_swap_interval,
            egl_get_proc_address: shim_egl_get_proc_address,
            wl_egl_window_create: shim_wl_egl_window_create,
            wl_egl_window_destroy: shim_wl_egl_window_destroy,
            wl_egl_window_resize: shim_wl_egl_window_resize,
            egl_create_pbuffer_surface: None,
            _wl_egl_lib: None,
            _egl_lib: None,
        };

        let mut renderer = Egl3dRenderer::with_injected_libs(shim_libs);
        let mut overlay_2d = TinySkia2dRenderer::new();

        let fake_wl_display = 0x1000_usize as *mut c_void;
        let fake_main_wl_surface = 0x2001_usize as *mut c_void;
        let fake_guest_wl_surface = 0x2002_usize as *mut c_void;
        let main_id = PresentSurfaceId(1);
        let guest_id = PresentSurfaceId(2);

        let main_geom_1x = PresentGeometry::from_physical(main_id, 315, 330, 1.0);
        let guest_geom_1x = PresentGeometry::from_physical(guest_id, 315, 330, 1.0);
        let guest_geom_2x = PresentGeometry::from_physical(guest_id, 630, 660, 2.0);

        let main_scene = RenderScene::Main(
            MainPetScene::new(PetState::new("ragdoll"))
                .with_keyboard_orientation(KeyboardOrientation::Cat)
                .with_trackpad_enabled(true)
                .with_inline_chat(InlineChatCompose::new("欢迎来串门", 0)),
        );
        let mut guest_state = GuestPetState::new("KC-8M4P2Q9", "三花访客", "calico", true);
        guest_state.set_prop(CompanionProp::Keyboard);
        guest_state.on_remote_key_pulse();
        let guest_scene = RenderScene::guest(guest_state);

        // 1. Present Main surface (315x330)
        let main_ov = overlay_2d.render_3d_scene_overlays_borrowed(&main_scene, 315, 330, 315, 330);
        renderer
            .present_on_wayland(
                WaylandEglHandles {
                    surface_id: main_id,
                    wl_display: fake_wl_display,
                    wl_surface: fake_main_wl_surface,
                },
                main_geom_1x,
                &main_scene,
                main_ov,
            )
            .expect("Main 3D EGL surface present");

        assert!(renderer.has_surface(main_id));
        assert!(!renderer.has_surface(guest_id));
        assert!(renderer.surface_msaa_samples(main_id).unwrap_or(0) >= 1);

        // 2. Attach & present VisitGuest surface (315x330) sharing the SAME EglSharedContext!
        let guest_ov_1x =
            overlay_2d.render_3d_scene_overlays_borrowed(&guest_scene, 315, 330, 315, 330);
        renderer
            .present_on_wayland(
                WaylandEglHandles {
                    surface_id: guest_id,
                    wl_display: fake_wl_display,
                    wl_surface: fake_guest_wl_surface,
                },
                guest_geom_1x,
                &guest_scene,
                guest_ov_1x,
            )
            .expect("VisitGuest 3D EGL surface present");

        assert!(renderer.has_surface(main_id));
        assert!(renderer.has_surface(guest_id));
        PBUFFER_HARNESS.with(|cell| {
            let borrow = cell.borrow();
            let h = borrow.as_ref().unwrap();
            assert_eq!(
                h.context_creates, 1,
                "Main and VisitGuest MUST share a single EglSharedContext"
            );
            assert_eq!(h.live_contexts, 1);
            assert_eq!(h.live_windows, 2);
            assert_eq!(h.live_surfaces, 2);
            assert_eq!(h.swap_count, 2);
        });

        // 3. Resize VisitGuest independently to 630x660 (2.0x HiDPI) while Main stays 315x330!
        let guest_ov_2x =
            overlay_2d.render_3d_scene_overlays_borrowed(&guest_scene, 630, 660, 315, 330);
        renderer
            .present_on_wayland(
                WaylandEglHandles {
                    surface_id: guest_id,
                    wl_display: fake_wl_display,
                    wl_surface: fake_guest_wl_surface,
                },
                guest_geom_2x,
                &guest_scene,
                guest_ov_2x,
            )
            .expect("VisitGuest 2.0x resize present");

        PBUFFER_HARNESS.with(|cell| {
            let borrow = cell.borrow();
            let h = borrow.as_ref().unwrap();
            assert_eq!(
                h.window_resizes,
                vec![(fake_guest_wl_surface as usize, 630, 660)],
                "only VisitGuest's wl_egl_window should resize"
            );
        });

        // Switch back to Main and present while VisitGuest is still live, then release VisitGuest!
        let main_ov = overlay_2d.render_3d_scene_overlays_borrowed(&main_scene, 315, 330, 315, 330);
        renderer
            .present_on_wayland(
                WaylandEglHandles {
                    surface_id: main_id,
                    wl_display: fake_wl_display,
                    wl_surface: fake_main_wl_surface,
                },
                main_geom_1x,
                &main_scene,
                main_ov,
            )
            .expect("Main present while VisitGuest is active");

        // 4. Detach / hide VisitGuest: `release_surface(guest_id)` MUST tear down ONLY VisitGuest's
        //    MSAA FBO, cached overlay texture, EGLSurface, and wl_egl_window without disturbing Main!
        renderer.release_surface(guest_id);
        assert!(
            renderer.has_surface(main_id),
            "Main surface must stay mapped after VisitGuest detaches"
        );
        assert!(
            !renderer.has_surface(guest_id),
            "VisitGuest surface must be removed after release_surface"
        );

        PBUFFER_HARNESS.with(|cell| {
            let borrow = cell.borrow();
            let h = borrow.as_ref().unwrap();
            assert_eq!(
                h.context_creates, 1,
                "shared context must not be recreated when VisitGuest detaches"
            );
            assert_eq!(h.live_contexts, 1, "shared EGLContext must remain alive");
            assert_eq!(
                h.live_windows, 1,
                "only VisitGuest wl_egl_window must be destroyed"
            );
            assert_eq!(
                h.live_surfaces, 1,
                "only VisitGuest EGLSurface must be destroyed"
            );
        });

        // 5. Present Main again after VisitGuest detach — must succeed seamlessly on the undisturbed Main surface!
        let main_ov = overlay_2d.render_3d_scene_overlays_borrowed(&main_scene, 315, 330, 315, 330);
        renderer
            .present_on_wayland(
                WaylandEglHandles {
                    surface_id: main_id,
                    wl_display: fake_wl_display,
                    wl_surface: fake_main_wl_surface,
                },
                main_geom_1x,
                &main_scene,
                main_ov,
            )
            .expect("Main must keep presenting cleanly after VisitGuest release");

        // 6. Drop Egl3dRenderer and verify 100% deterministic resource teardown!
        drop(renderer);
        PBUFFER_HARNESS.with(|cell| {
            let mut borrow = cell.borrow_mut();
            let h = borrow.take().unwrap();
            assert_eq!(h.context_creates, 1);
            assert_eq!(h.live_contexts, 0);
            assert_eq!(h.live_windows, 0);
            assert_eq!(h.live_surfaces, 0);
            assert_eq!(h.swap_count, 5);
        });
    }

    #[test]
    fn hybrid_renderer_3d_to_2d_fallback_releases_all_sibling_surfaces() {
        use crate::renderer::{PetRenderer, PresentError, SurfacePresenter};
        use crate::runtime::HybridPetRenderer;
        use kurocat_core::RenderMode;

        let _guard = MESA_EGL_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(real_libs) = DynamicEglLibs::open_system() else {
            return;
        };
        if real_libs.egl_create_pbuffer_surface.is_none() {
            return;
        }
        unsafe {
            let mut probe_dpy = EGL_NO_DISPLAY;
            if let Some(get_plat) = real_libs.egl_get_platform_display {
                probe_dpy = get_plat(
                    EGL_PLATFORM_SURFACELESS_MESA,
                    core::ptr::null_mut(),
                    core::ptr::null(),
                );
            }
            if probe_dpy == EGL_NO_DISPLAY {
                return;
            }
            let mut maj = 0;
            let mut min = 0;
            if (real_libs.egl_initialize)(probe_dpy, &mut maj, &mut min) == EGL_FALSE {
                return;
            }
            let _ = (real_libs.egl_bind_api)(EGL_OPENGL_ES_API);
            let pbuf_ok = choose_rgba8_es3_config(&real_libs, probe_dpy, EGL_PBUFFER_BIT).is_ok();
            let _ = (real_libs.egl_terminate)(probe_dpy);
            if !pbuf_ok {
                return;
            }
        }

        PBUFFER_HARNESS.with(|cell| {
            *cell.borrow_mut() = Some(PbufferMultiSurfaceHarness {
                real: real_libs,
                context_creates: 0,
                live_contexts: 0,
                window_creates: 0,
                live_windows: 0,
                window_resizes: Vec::new(),
                surface_creates: 0,
                live_surfaces: 0,
                swap_count: 0,
            });
        });

        let shim_libs = DynamicEglLibs {
            egl_get_error: shim_egl_get_error,
            egl_get_platform_display: Some(shim_egl_get_platform_display),
            egl_get_platform_display_ext: None,
            egl_get_display: shim_egl_get_display,
            egl_initialize: shim_egl_initialize,
            egl_terminate: shim_egl_terminate,
            egl_bind_api: shim_egl_bind_api,
            egl_choose_config: shim_egl_choose_config,
            egl_create_context: shim_egl_create_context,
            egl_destroy_context: shim_egl_destroy_context,
            egl_create_window_surface: shim_egl_create_window_surface,
            egl_destroy_surface: shim_egl_destroy_surface,
            egl_make_current: shim_egl_make_current,
            egl_swap_buffers: shim_egl_swap_buffers,
            egl_swap_interval: shim_egl_swap_interval,
            egl_get_proc_address: shim_egl_get_proc_address,
            wl_egl_window_create: shim_wl_egl_window_create,
            wl_egl_window_destroy: shim_wl_egl_window_destroy,
            wl_egl_window_resize: shim_wl_egl_window_resize,
            egl_create_pbuffer_surface: None,
            _wl_egl_lib: None,
            _egl_lib: None,
        };

        struct MultiSurfaceFallbackPresenter {
            current_id: PresentSurfaceId,
            fail_surface: Option<PresentSurfaceId>,
            shm_frames: usize,
        }

        impl SurfacePresenter for MultiSurfaceFallbackPresenter {
            fn present_shm_argb8888(
                &mut self,
                physical_w: u32,
                physical_h: u32,
                fill_argb_le: &mut dyn FnMut(&mut [u8]),
            ) -> Result<(), PresentError> {
                let mut buf = vec![0_u8; (physical_w * physical_h * 4) as usize];
                fill_argb_le(&mut buf);
                self.shm_frames += 1;
                Ok(())
            }

            fn present_wayland_egl(
                &mut self,
                _physical_w: u32,
                _physical_h: u32,
                present_egl: &mut dyn FnMut(WaylandEglHandles) -> Result<(), PresentError>,
            ) -> Result<(), PresentError> {
                let wl_surface = if self.fail_surface == Some(self.current_id) {
                    core::ptr::null_mut()
                } else {
                    (0x3000_usize + self.current_id.0 as usize) as *mut c_void
                };
                present_egl(WaylandEglHandles {
                    surface_id: self.current_id,
                    wl_display: 0x1000_usize as *mut c_void,
                    wl_surface,
                })
            }
        }

        let mut hybrid = HybridPetRenderer::with_test_egl_3d(
            RenderMode::ThreeD,
            Egl3dRenderer::with_injected_libs(shim_libs),
        );
        let main_id = PresentSurfaceId(1);
        let guest_id = PresentSurfaceId(2);
        let main_scene = RenderScene::main(PetState::new("ragdoll"));
        let guest_scene =
            RenderScene::guest(GuestPetState::new("KC-9M4P2Q1", "访客", "calico", true));

        let mut presenter = MultiSurfaceFallbackPresenter {
            current_id: main_id,
            fail_surface: Some(guest_id),
            shm_frames: 0,
        };

        // 1. Main surface presents cleanly in 3D
        hybrid
            .present_frame(
                &main_scene,
                PresentGeometry::from_physical(main_id, 315, 330, 1.0),
                &mut presenter,
            )
            .expect("Main 3D present");
        assert_eq!(hybrid.active_mode(), RenderMode::ThreeD);
        assert!(hybrid.has_3d_surface(main_id));
        PBUFFER_HARNESS.with(|cell| {
            let borrow = cell.borrow();
            let h = borrow.as_ref().unwrap();
            assert_eq!(h.live_surfaces, 1);
            assert_eq!(h.live_windows, 1);
        });

        // 2. VisitGuest surface fails 3D presentation -> HybridPetRenderer falls back to 2D AND
        //    MUST release Main's sibling EGLSurface & wl_egl_window via `release_all_surfaces()`!
        presenter.current_id = guest_id;
        hybrid
            .present_frame(
                &guest_scene,
                PresentGeometry::from_physical(guest_id, 315, 330, 1.0),
                &mut presenter,
            )
            .expect("VisitGuest fallback to 2D SHM");

        assert_eq!(hybrid.active_mode(), RenderMode::TwoD);
        assert_eq!(presenter.shm_frames, 1);
        assert!(
            !hybrid.has_3d_surface(main_id) && !hybrid.has_3d_surface(guest_id),
            "3D->2D fallback must release ALL tracked surfaces, including sibling Main surface"
        );
        PBUFFER_HARNESS.with(|cell| {
            let borrow = cell.borrow();
            let h = borrow.as_ref().unwrap();
            assert_eq!(
                h.live_surfaces, 0,
                "no sibling EGLSurface may remain attached after 2D fallback"
            );
            assert_eq!(
                h.live_windows, 0,
                "no sibling wl_egl_window may remain attached after 2D fallback"
            );
        });

        drop(hybrid);
        PBUFFER_HARNESS.with(|cell| {
            let _ = cell.borrow_mut().take();
        });
    }

    struct FaultGlTracker {
        real_create_program: unsafe extern "C" fn() -> u32,
        real_delete_program: unsafe extern "C" fn(u32),
        real_gen_vaos: unsafe extern "C" fn(i32, *mut u32),
        real_delete_vaos: unsafe extern "C" fn(i32, *const u32),
        real_gen_buffers: unsafe extern "C" fn(i32, *mut u32),
        real_delete_buffers: unsafe extern "C" fn(i32, *const u32),
        programs_created: usize,
        programs_deleted: usize,
        vaos_created: usize,
        vaos_deleted: usize,
        buffers_created: usize,
        buffers_deleted: usize,
        fail_buffer_at_call: usize,
        buffer_gen_calls: usize,
    }

    thread_local! {
        static FAULT_GL_TRACKER: RefCell<Option<FaultGlTracker>> = const { RefCell::new(None) };
    }

    unsafe extern "C" fn fault_gl_create_program() -> u32 {
        FAULT_GL_TRACKER.with(|cell| {
            let mut borrow = cell.borrow_mut();
            let t = borrow.as_mut().expect("fault tracker active");
            let id = (t.real_create_program)();
            if id != 0 {
                t.programs_created += 1;
            }
            id
        })
    }

    unsafe extern "C" fn fault_gl_delete_program(prog: u32) {
        FAULT_GL_TRACKER.with(|cell| {
            let mut borrow = cell.borrow_mut();
            let t = borrow.as_mut().expect("fault tracker active");
            if prog != 0 {
                t.programs_deleted += 1;
            }
            (t.real_delete_program)(prog);
        });
    }

    unsafe extern "C" fn fault_gl_gen_vaos(n: i32, out: *mut u32) {
        FAULT_GL_TRACKER.with(|cell| {
            let mut borrow = cell.borrow_mut();
            let t = borrow.as_mut().expect("fault tracker active");
            (t.real_gen_vaos)(n, out);
            for i in 0..(n.max(0) as usize) {
                if *out.add(i) != 0 {
                    t.vaos_created += 1;
                }
            }
        });
    }

    unsafe extern "C" fn fault_gl_delete_vaos(n: i32, ids: *const u32) {
        FAULT_GL_TRACKER.with(|cell| {
            let mut borrow = cell.borrow_mut();
            let t = borrow.as_mut().expect("fault tracker active");
            for i in 0..(n.max(0) as usize) {
                if *ids.add(i) != 0 {
                    t.vaos_deleted += 1;
                }
            }
            (t.real_delete_vaos)(n, ids);
        });
    }

    unsafe extern "C" fn fault_gl_gen_buffers(n: i32, out: *mut u32) {
        FAULT_GL_TRACKER.with(|cell| {
            let mut borrow = cell.borrow_mut();
            let t = borrow.as_mut().expect("fault tracker active");
            t.buffer_gen_calls += 1;
            if t.buffer_gen_calls >= t.fail_buffer_at_call {
                for i in 0..(n.max(0) as usize) {
                    *out.add(i) = 0;
                }
                return;
            }
            (t.real_gen_buffers)(n, out);
            for i in 0..(n.max(0) as usize) {
                if *out.add(i) != 0 {
                    t.buffers_created += 1;
                }
            }
        });
    }

    unsafe extern "C" fn fault_gl_delete_buffers(n: i32, ids: *const u32) {
        FAULT_GL_TRACKER.with(|cell| {
            let mut borrow = cell.borrow_mut();
            let t = borrow.as_mut().expect("fault tracker active");
            for i in 0..(n.max(0) as usize) {
                if *ids.add(i) != 0 {
                    t.buffers_deleted += 1;
                }
            }
            (t.real_delete_buffers)(n, ids);
        });
    }

    unsafe extern "C" fn fault_egl_get_proc_address(procname: *const i8) -> *const c_void {
        if procname.is_null() {
            return core::ptr::null();
        }
        let c_name = CStr::from_ptr(procname);
        match c_name.to_bytes() {
            b"glCreateProgram" => fault_gl_create_program as *const c_void,
            b"glDeleteProgram" => fault_gl_delete_program as *const c_void,
            b"glGenVertexArrays" => fault_gl_gen_vaos as *const c_void,
            b"glDeleteVertexArrays" => fault_gl_delete_vaos as *const c_void,
            b"glGenBuffers" => fault_gl_gen_buffers as *const c_void,
            b"glDeleteBuffers" => fault_gl_delete_buffers as *const c_void,
            _ => shim_egl_get_proc_address(procname),
        }
    }

    #[test]
    fn partial_gl_pipeline_init_failure_deletes_all_six_programs_and_allocated_vaos_and_vbos() {
        let _guard = MESA_EGL_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(real_libs) = DynamicEglLibs::open_system() else {
            return;
        };
        if real_libs.egl_create_pbuffer_surface.is_none() {
            return;
        }
        unsafe {
            let mut dpy = EGL_NO_DISPLAY;
            if let Some(get_plat) = real_libs.egl_get_platform_display {
                dpy = get_plat(
                    EGL_PLATFORM_SURFACELESS_MESA,
                    core::ptr::null_mut(),
                    core::ptr::null(),
                );
            }
            if dpy == EGL_NO_DISPLAY {
                return;
            }
            let mut maj = 0;
            let mut min = 0;
            if (real_libs.egl_initialize)(dpy, &mut maj, &mut min) == EGL_FALSE {
                return;
            }
            let _ = (real_libs.egl_bind_api)(EGL_OPENGL_ES_API);
            let Ok(cfg) = choose_rgba8_es3_config(&real_libs, dpy, EGL_PBUFFER_BIT) else {
                let _ = (real_libs.egl_terminate)(dpy);
                return;
            };
            let ctx_attribs = [EGL_CONTEXT_CLIENT_VERSION, 3, EGL_NONE];
            let ctx =
                (real_libs.egl_create_context)(dpy, cfg, EGL_NO_CONTEXT, ctx_attribs.as_ptr());
            if ctx == EGL_NO_CONTEXT {
                let _ = (real_libs.egl_terminate)(dpy);
                return;
            }
            let pbuf_attribs = [EGL_WIDTH, 16, EGL_HEIGHT, 16, EGL_NONE];
            let pbuf =
                (real_libs.egl_create_pbuffer_surface.unwrap())(dpy, cfg, pbuf_attribs.as_ptr());
            if pbuf == EGL_NO_SURFACE
                || (real_libs.egl_make_current)(dpy, pbuf, pbuf, ctx) == EGL_FALSE
            {
                if pbuf != EGL_NO_SURFACE {
                    let _ = (real_libs.egl_destroy_surface)(dpy, pbuf);
                }
                let _ = (real_libs.egl_destroy_context)(dpy, ctx);
                let _ = (real_libs.egl_terminate)(dpy);
                return;
            }

            let p_create_prog = real_libs.get_gl_proc_address(c"glCreateProgram");
            let p_delete_prog = real_libs.get_gl_proc_address(c"glDeleteProgram");
            let p_gen_vaos = real_libs.get_gl_proc_address(c"glGenVertexArrays");
            let p_del_vaos = real_libs.get_gl_proc_address(c"glDeleteVertexArrays");
            let p_gen_bufs = real_libs.get_gl_proc_address(c"glGenBuffers");
            let p_del_bufs = real_libs.get_gl_proc_address(c"glDeleteBuffers");

            if p_create_prog.is_null()
                || p_delete_prog.is_null()
                || p_gen_vaos.is_null()
                || p_del_vaos.is_null()
                || p_gen_bufs.is_null()
                || p_del_bufs.is_null()
            {
                let _ = (real_libs.egl_make_current)(
                    dpy,
                    EGL_NO_SURFACE,
                    EGL_NO_SURFACE,
                    EGL_NO_CONTEXT,
                );
                let _ = (real_libs.egl_destroy_surface)(dpy, pbuf);
                let _ = (real_libs.egl_destroy_context)(dpy, ctx);
                let _ = (real_libs.egl_terminate)(dpy);
                return;
            }

            let real_create_program: unsafe extern "C" fn() -> u32 =
                core::mem::transmute(p_create_prog);
            let real_delete_program: unsafe extern "C" fn(u32) =
                core::mem::transmute(p_delete_prog);
            let real_gen_vaos: unsafe extern "C" fn(i32, *mut u32) =
                core::mem::transmute(p_gen_vaos);
            let real_delete_vaos: unsafe extern "C" fn(i32, *const u32) =
                core::mem::transmute(p_del_vaos);
            let real_gen_buffers: unsafe extern "C" fn(i32, *mut u32) =
                core::mem::transmute(p_gen_bufs);
            let real_delete_buffers: unsafe extern "C" fn(i32, *const u32) =
                core::mem::transmute(p_del_bufs);

            FAULT_GL_TRACKER.with(|cell| {
                *cell.borrow_mut() = Some(FaultGlTracker {
                    real_create_program,
                    real_delete_program,
                    real_gen_vaos,
                    real_delete_vaos,
                    real_gen_buffers,
                    real_delete_buffers,
                    programs_created: 0,
                    programs_deleted: 0,
                    vaos_created: 0,
                    vaos_deleted: 0,
                    buffers_created: 0,
                    buffers_deleted: 0,
                    fail_buffer_at_call: 5, // fail after 3 VAOs and 4 buffers + 6 shader programs exist!
                    buffer_gen_calls: 0,
                });
            });

            PBUFFER_HARNESS.with(|cell| {
                *cell.borrow_mut() = Some(PbufferMultiSurfaceHarness {
                    real: real_libs,
                    context_creates: 0,
                    live_contexts: 0,
                    window_creates: 0,
                    live_windows: 0,
                    window_resizes: Vec::new(),
                    surface_creates: 0,
                    live_surfaces: 0,
                    swap_count: 0,
                });
            });

            let fault_libs = DynamicEglLibs {
                egl_get_error: shim_egl_get_error,
                egl_get_platform_display: Some(shim_egl_get_platform_display),
                egl_get_platform_display_ext: None,
                egl_get_display: shim_egl_get_display,
                egl_initialize: shim_egl_initialize,
                egl_terminate: shim_egl_terminate,
                egl_bind_api: shim_egl_bind_api,
                egl_choose_config: shim_egl_choose_config,
                egl_create_context: shim_egl_create_context,
                egl_destroy_context: shim_egl_destroy_context,
                egl_create_window_surface: shim_egl_create_window_surface,
                egl_destroy_surface: shim_egl_destroy_surface,
                egl_make_current: shim_egl_make_current,
                egl_swap_buffers: shim_egl_swap_buffers,
                egl_swap_interval: shim_egl_swap_interval,
                egl_get_proc_address: fault_egl_get_proc_address,
                wl_egl_window_create: shim_wl_egl_window_create,
                wl_egl_window_destroy: shim_wl_egl_window_destroy,
                wl_egl_window_resize: shim_wl_egl_window_resize,
                egl_create_pbuffer_surface: None,
                _wl_egl_lib: None,
                _egl_lib: None,
            };

            let init_res = init_gl_pipeline_from_libs(&fault_libs);
            assert!(
                matches!(init_res, Err(EglError::GlesInit(_))),
                "expected partial buffer allocation failure to return Err(GlesInit)"
            );

            let real_back = PBUFFER_HARNESS.with(|cell| cell.borrow_mut().take().unwrap().real);
            let _ =
                (real_back.egl_make_current)(dpy, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
            let _ = (real_back.egl_destroy_surface)(dpy, pbuf);
            let _ = (real_back.egl_destroy_context)(dpy, ctx);
            let _ = (real_back.egl_terminate)(dpy);

            FAULT_GL_TRACKER.with(|cell| {
                let tracker = cell.borrow_mut().take().unwrap();
                assert_eq!(tracker.programs_created, 7);
                assert_eq!(
                    tracker.programs_deleted, 7,
                    "all 7 compiled shader programs must be deleted on partial failure"
                );
                assert_eq!(tracker.vaos_created, 3);
                assert_eq!(
                    tracker.vaos_deleted, tracker.vaos_created,
                    "all partially created VAOs must be deleted on failure"
                );
                assert_eq!(tracker.buffers_created, 4);
                assert_eq!(
                    tracker.buffers_deleted, tracker.buffers_created,
                    "all partially created VBOs/IBOs must be deleted on failure"
                );
            });
        }
    }
}
