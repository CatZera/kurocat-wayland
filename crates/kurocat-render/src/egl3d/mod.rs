//! Direct `glow` (OpenGL ES 3.0) + dynamic `dlopen` `wayland-egl` 3D renderer (ADR 0007, ADR 0010).
//!
//! Renders directly onto a transparent `wl_egl_window` (`EGL_ALPHA_SIZE=8`, `eglSwapInterval(0)`)
//! via an offscreen `4x -> 2x -> 1x` MSAA Renderbuffer FBO resolved with `glBlitFramebuffer`,
//! compositing 2D text/IME UI through an on-demand premultiplied **Overlay Quad** only when active.

pub mod dlopen;
pub mod mesh;

use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::ffi::{c_int, c_void};

use glow::HasContext;

pub use dlopen::{DynamicEglLibs, EglError, DEFAULT_EGL_SONAMES, DEFAULT_WAYLAND_EGL_SONAMES};
use dlopen::{
    EGLConfig, EGLContext, EGLDisplay, EGLSurface, EGLint, EGL_ALPHA_SIZE, EGL_BLUE_SIZE,
    EGL_CONTEXT_CLIENT_VERSION, EGL_DEPTH_SIZE, EGL_FALSE, EGL_GREEN_SIZE, EGL_NONE,
    EGL_NO_CONTEXT, EGL_NO_DISPLAY, EGL_NO_SURFACE, EGL_OPENGL_ES3_BIT, EGL_OPENGL_ES_API,
    EGL_RED_SIZE, EGL_RENDERABLE_TYPE, EGL_SURFACE_TYPE, EGL_WINDOW_BIT,
};
use mesh::{
    build_placeholder_cat_mesh, build_scene_uniforms, msaa_sample_candidates, VERTEX_FLOATS,
};

use crate::renderer::{PresentGeometry, PresentSurfaceId, RenderScene, WaylandEglHandles};

const GL_VERSION_ENUM: u32 = 0x1F02;

const CAT_VERT_SRC: &str = r#"#version 300 es
precision highp float;

layout(location = 0) in vec3 a_pos;
layout(location = 1) in vec3 a_normal;
layout(location = 2) in float a_part;

uniform mat4 u_mvp;
uniform mat3 u_model_rot;

out vec3 v_normal;
out float v_part;

void main() {
    v_normal = normalize(u_model_rot * a_normal);
    v_part = a_part;
    gl_Position = u_mvp * vec4(a_pos, 1.0);
}
"#;

const CAT_FRAG_SRC: &str = r#"#version 300 es
precision mediump float;

in vec3 v_normal;
in float v_part;

uniform vec3 u_primary_rgb;
uniform vec3 u_secondary_rgb;
uniform vec3 u_desk_rgb;
uniform float u_opacity;

out vec4 frag_color;

void main() {
    vec3 n = normalize(v_normal);
    vec3 base_rgb;
    if (v_part > 1.5) {
        base_rgb = u_desk_rgb;
    } else {
        base_rgb = mix(u_primary_rgb, u_secondary_rgb, clamp(v_part, 0.0, 1.0));
    }

    vec3 key_dir = normalize(vec3(-0.38, 0.76, 0.52));
    vec3 view_dir = vec3(0.0, 0.38, 0.92);

    // Soft plush half-Lambert key + warm sky hemisphere + subtle rim highlight
    float half_lambert = dot(n, key_dir) * 0.5 + 0.5;
    float diffuse = half_lambert * half_lambert;
    float sky = n.y * 0.5 + 0.5;
    float rim = pow(1.0 - max(dot(n, view_dir), 0.0), 2.6);

    vec3 lit = base_rgb * (0.44 + 0.56 * diffuse)
             + base_rgb * (0.08 * sky)
             + vec3(0.10, 0.11, 0.13) * (rim * 0.45);
    lit = clamp(lit, 0.0, 1.0);

    // Premultiplied RGBA8 output for transparent Wayland compositing
    frag_color = vec4(lit * u_opacity, u_opacity);
}
"#;

const OVERLAY_VERT_SRC: &str = r#"#version 300 es
precision highp float;

out vec2 v_uv;

void main() {
    vec2 pos = vec2(
        (gl_VertexID == 1) ? 3.0 : -1.0,
        (gl_VertexID == 2) ? 3.0 : -1.0
    );
    // tiny-skia row 0 is the top of the surface (uv.y = 0 at NDC y = +1)
    v_uv = vec2((pos.x + 1.0) * 0.5, (1.0 - pos.y) * 0.5);
    gl_Position = vec4(pos, 0.0, 1.0);
}
"#;

const OVERLAY_FRAG_SRC: &str = r#"#version 300 es
precision mediump float;

in vec2 v_uv;
uniform sampler2D u_overlay_tex;

out vec4 frag_color;

void main() {
    frag_color = texture(u_overlay_tex, v_uv);
}
"#;

struct EglSharedContext {
    wl_display: *mut c_void,
    egl_display: EGLDisplay,
    egl_config: EGLConfig,
    egl_context: EGLContext,
    current_surface: Option<EGLSurface>,
}

struct GlPipelineState {
    gl: glow::Context,
    cat_program: glow::Program,
    u_mvp: Option<glow::UniformLocation>,
    u_model_rot: Option<glow::UniformLocation>,
    u_primary_rgb: Option<glow::UniformLocation>,
    u_secondary_rgb: Option<glow::UniformLocation>,
    u_desk_rgb: Option<glow::UniformLocation>,
    u_opacity: Option<glow::UniformLocation>,
    cat_vao: glow::VertexArray,
    cat_vbo: glow::Buffer,
    cat_ibo: glow::Buffer,
    cat_only_index_count: i32,
    with_desk_index_count: i32,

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

        // If `wl_display` changed across a full shell reconnect, tear down old EGL state cleanly first.
        if self
            .shared
            .as_ref()
            .is_some_and(|ctx| ctx.wl_display != handles.wl_display)
        {
            self.teardown_all_egl();
        }

        // If the same `PresentSurfaceId` was rebound to a different `wl_surface` pointer, release old surface first.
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

            let egl_config = choose_rgba8_es3_config(libs, egl_display)?;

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

        // Pre-verify `glGetString(GL_VERSION)` is non-null before `glow::Context::from_loader_function_cstr`
        // (which asserts non-null `GL_VERSION` internally).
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
        let gl = unsafe {
            glow::Context::from_loader_function_cstr(|name| libs.get_gl_proc_address(name))
        };

        if gl.version().major < 3 {
            return Err(EglError::GlesInit(format!(
                "OpenGL ES 3.0+ required, driver reported {}.{}",
                gl.version().major,
                gl.version().minor
            )));
        }

        let cat_program = compile_program(&gl, CAT_VERT_SRC, CAT_FRAG_SRC, "cat_placeholder")?;
        let overlay_program =
            match compile_program(&gl, OVERLAY_VERT_SRC, OVERLAY_FRAG_SRC, "overlay_quad") {
                Ok(prog) => prog,
                Err(err) => {
                    // SAFETY: `cat_program` was created on `gl`.
                    unsafe {
                        gl.delete_program(cat_program);
                    }
                    return Err(err);
                }
            };

        let mesh_data = build_placeholder_cat_mesh();

        // SAFETY: All buffer, VAO, uniform, and texture calls execute on the newly verified GLES 3.0 context.
        let pipeline_res = unsafe {
            (|| -> Result<GlPipelineState, String> {
                let cat_vao = gl.create_vertex_array()?;
                let cat_vbo = gl.create_buffer()?;
                let cat_ibo = gl.create_buffer()?;
                let overlay_vao = gl.create_vertex_array()?;
                let overlay_tex = gl.create_texture()?;

                gl.bind_vertex_array(Some(cat_vao));

                gl.bind_buffer(glow::ARRAY_BUFFER, Some(cat_vbo));
                let vert_bytes = core::slice::from_raw_parts(
                    mesh_data.vertices.as_ptr().cast::<u8>(),
                    mesh_data.vertices.len() * core::mem::size_of::<f32>(),
                );
                gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, vert_bytes, glow::STATIC_DRAW);

                gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(cat_ibo));
                let idx_bytes = core::slice::from_raw_parts(
                    mesh_data.indices.as_ptr().cast::<u8>(),
                    mesh_data.indices.len() * core::mem::size_of::<u16>(),
                );
                gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, idx_bytes, glow::STATIC_DRAW);

                let stride = (VERTEX_FLOATS * core::mem::size_of::<f32>()) as i32;
                gl.enable_vertex_attrib_array(0);
                gl.vertex_attrib_pointer_f32(0, 3, glow::FLOAT, false, stride, 0);
                gl.enable_vertex_attrib_array(1);
                gl.vertex_attrib_pointer_f32(
                    1,
                    3,
                    glow::FLOAT,
                    false,
                    stride,
                    (3 * core::mem::size_of::<f32>()) as i32,
                );
                gl.enable_vertex_attrib_array(2);
                gl.vertex_attrib_pointer_f32(
                    2,
                    1,
                    glow::FLOAT,
                    false,
                    stride,
                    (6 * core::mem::size_of::<f32>()) as i32,
                );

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

                let u_mvp = gl.get_uniform_location(cat_program, "u_mvp");
                let u_model_rot = gl.get_uniform_location(cat_program, "u_model_rot");
                let u_primary_rgb = gl.get_uniform_location(cat_program, "u_primary_rgb");
                let u_secondary_rgb = gl.get_uniform_location(cat_program, "u_secondary_rgb");
                let u_desk_rgb = gl.get_uniform_location(cat_program, "u_desk_rgb");
                let u_opacity = gl.get_uniform_location(cat_program, "u_opacity");
                let u_overlay_tex = gl.get_uniform_location(overlay_program, "u_overlay_tex");

                Ok(GlPipelineState {
                    gl,
                    cat_program,
                    u_mvp,
                    u_model_rot,
                    u_primary_rgb,
                    u_secondary_rgb,
                    u_desk_rgb,
                    u_opacity,
                    cat_vao,
                    cat_vbo,
                    cat_ibo,
                    cat_only_index_count: mesh_data.cat_only_index_count,
                    with_desk_index_count: mesh_data.with_desk_index_count,
                    overlay_program,
                    u_overlay_tex,
                    overlay_vao,
                    overlay_tex,
                    overlay_tex_size: (0, 0),
                })
            })()
        };

        self.pipeline = Some(pipeline_res.map_err(EglError::GlesInit)?);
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
        let uniforms = build_scene_uniforms(scene, aspect);
        let draw_count = if uniforms.show_desk {
            pipeline.with_desk_index_count
        } else {
            pipeline.cat_only_index_count
        };

        let gl = &pipeline.gl;

        // SAFETY: Current GLES 3.0 context and validated FBO/VAO/program handles are bound.
        unsafe {
            // 1. Render transparent 3D placeholder silhouette into offscreen MSAA FBO
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(msaa.fbo));
            gl.viewport(0, 0, pw, ph);
            gl.disable(glow::SCISSOR_TEST);
            gl.disable(glow::CULL_FACE);
            gl.disable(glow::BLEND);
            gl.enable(glow::DEPTH_TEST);
            gl.depth_func(glow::LESS);
            gl.depth_mask(true);
            gl.clear_color(0.0, 0.0, 0.0, 0.0);
            gl.clear(glow::COLOR_BUFFER_BIT | glow::DEPTH_BUFFER_BIT);

            gl.use_program(Some(pipeline.cat_program));
            gl.uniform_matrix_4_f32_slice(pipeline.u_mvp.as_ref(), false, &uniforms.mvp);
            gl.uniform_matrix_3_f32_slice(
                pipeline.u_model_rot.as_ref(),
                false,
                &uniforms.model_rot,
            );
            gl.uniform_3_f32_slice(pipeline.u_primary_rgb.as_ref(), &uniforms.primary_rgb);
            gl.uniform_3_f32_slice(pipeline.u_secondary_rgb.as_ref(), &uniforms.secondary_rgb);
            gl.uniform_3_f32_slice(pipeline.u_desk_rgb.as_ref(), &uniforms.desk_rgb);
            gl.uniform_1_f32(pipeline.u_opacity.as_ref(), uniforms.opacity);

            gl.bind_vertex_array(Some(pipeline.cat_vao));
            gl.draw_elements(glow::TRIANGLES, draw_count, glow::UNSIGNED_SHORT, 0);
            gl.bind_vertex_array(None);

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
                // Attempt surfaceless `eglMakeCurrent` (`EGL_KHR_surfaceless_context`) to delete GL objects explicitly;
                // `eglDestroyContext` below also frees all remaining context-owned objects unconditionally.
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

fn choose_rgba8_es3_config(
    libs: &DynamicEglLibs,
    egl_display: EGLDisplay,
) -> Result<EGLConfig, EglError> {
    for min_depth in [16, 0] {
        let attribs: [EGLint; 15] = [
            EGL_SURFACE_TYPE,
            EGL_WINDOW_BIT,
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
        detail: "no transparent RGBA8 OpenGL ES 3.0 window config found".to_string(),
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
        gl.delete_buffer(pipeline.cat_ibo);
        gl.delete_buffer(pipeline.cat_vbo);
        gl.delete_vertex_array(pipeline.cat_vao);
        gl.delete_program(pipeline.overlay_program);
        gl.delete_program(pipeline.cat_program);
    }
}
