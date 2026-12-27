//! Isolated `unsafe` dynamic `dlopen` loader for `libEGL.so.1` and `libwayland-egl.so.1` (ADR 0007, ADR 0010).
//!
//! Resolves EGL 1.5 / `EGL_KHR_platform_wayland` and `wayland-egl` function pointers strictly at runtime
//! via `libc::dlopen` / `libc::dlsym` so the `kurocat-wayland` binary carries zero hard-linked
//! `libEGL`, `libwayland-egl`, or `libGLESv2` ELF `DT_NEEDED` entries.

use core::ffi::{c_char, c_int, c_void, CStr};
use core::ptr::NonNull;
use std::ffi::CString;

use thiserror::Error;

pub type EGLBoolean = u32;
pub type EGLint = i32;
pub type EGLenum = u32;
pub type EGLAttrib = isize;
pub type EGLDisplay = *mut c_void;
pub type EGLConfig = *mut c_void;
pub type EGLContext = *mut c_void;
pub type EGLSurface = *mut c_void;
pub type EGLNativeDisplayType = *mut c_void;
pub type EGLNativeWindowType = *mut c_void;

pub const EGL_FALSE: EGLBoolean = 0;
pub const EGL_NO_CONTEXT: EGLContext = core::ptr::null_mut();
pub const EGL_NO_DISPLAY: EGLDisplay = core::ptr::null_mut();
pub const EGL_NO_SURFACE: EGLSurface = core::ptr::null_mut();

pub const EGL_SUCCESS: EGLint = 0x3000;
pub const EGL_ALPHA_SIZE: EGLint = 0x3021;
pub const EGL_BLUE_SIZE: EGLint = 0x3022;
pub const EGL_GREEN_SIZE: EGLint = 0x3023;
pub const EGL_RED_SIZE: EGLint = 0x3024;
pub const EGL_DEPTH_SIZE: EGLint = 0x3025;
pub const EGL_SURFACE_TYPE: EGLint = 0x3033;
pub const EGL_NONE: EGLint = 0x3038;
pub const EGL_RENDERABLE_TYPE: EGLint = 0x3040;
pub const EGL_PBUFFER_BIT: EGLint = 0x0001;
pub const EGL_WINDOW_BIT: EGLint = 0x0004;
pub const EGL_HEIGHT: EGLint = 0x3056;
pub const EGL_WIDTH: EGLint = 0x3057;
pub const EGL_OPENGL_ES_API: EGLenum = 0x30A0;
pub const EGL_CONTEXT_CLIENT_VERSION: EGLint = 0x3098;
pub const EGL_OPENGL_ES3_BIT: EGLint = 0x0000_0040;
pub const EGL_PLATFORM_WAYLAND_KHR: EGLenum = 0x31D8;

/// Standard Linux SONAME search order for `libEGL`.
pub const DEFAULT_EGL_SONAMES: &[&str] = &["libEGL.so.1", "libEGL.so"];

/// Standard Linux SONAME search order for `libwayland-egl`.
pub const DEFAULT_WAYLAND_EGL_SONAMES: &[&str] = &["libwayland-egl.so.1", "libwayland-egl.so"];

/// Structured error returned by [`DynamicEglLibs`] or `Egl3dRenderer` initialization/presentation.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum EglError {
    #[error("failed loading dynamic library ({candidates}): {detail}")]
    LibraryLoad { candidates: String, detail: String },

    #[error("missing required symbol `{symbol}` in `{library}`: {detail}")]
    MissingSymbol {
        library: String,
        symbol: &'static str,
        detail: String,
    },

    #[error("EGL initialization failed ({step}, error=0x{egl_error:04X}): {detail}")]
    EglCall {
        step: &'static str,
        egl_error: EGLint,
        detail: String,
    },

    #[error("OpenGL ES 3.0 initialization failed: {0}")]
    GlesInit(String),
}

type FnEglGetError = unsafe extern "C" fn() -> EGLint;
type FnEglGetPlatformDisplay = unsafe extern "C" fn(
    platform: EGLenum,
    native_display: *mut c_void,
    attrib_list: *const EGLAttrib,
) -> EGLDisplay;
type FnEglGetPlatformDisplayExt = unsafe extern "C" fn(
    platform: EGLenum,
    native_display: *mut c_void,
    attrib_list: *const EGLint,
) -> EGLDisplay;
type FnEglGetDisplay = unsafe extern "C" fn(display_id: EGLNativeDisplayType) -> EGLDisplay;
type FnEglInitialize =
    unsafe extern "C" fn(dpy: EGLDisplay, major: *mut EGLint, minor: *mut EGLint) -> EGLBoolean;
type FnEglTerminate = unsafe extern "C" fn(dpy: EGLDisplay) -> EGLBoolean;
type FnEglBindApi = unsafe extern "C" fn(api: EGLenum) -> EGLBoolean;
type FnEglChooseConfig = unsafe extern "C" fn(
    dpy: EGLDisplay,
    attrib_list: *const EGLint,
    configs: *mut EGLConfig,
    config_size: EGLint,
    num_config: *mut EGLint,
) -> EGLBoolean;
type FnEglCreateContext = unsafe extern "C" fn(
    dpy: EGLDisplay,
    config: EGLConfig,
    share_context: EGLContext,
    attrib_list: *const EGLint,
) -> EGLContext;
type FnEglDestroyContext = unsafe extern "C" fn(dpy: EGLDisplay, ctx: EGLContext) -> EGLBoolean;
type FnEglCreateWindowSurface = unsafe extern "C" fn(
    dpy: EGLDisplay,
    config: EGLConfig,
    win: EGLNativeWindowType,
    attrib_list: *const EGLint,
) -> EGLSurface;
#[cfg(test)]
pub(crate) type FnEglCreatePbufferSurface = unsafe extern "C" fn(
    dpy: EGLDisplay,
    config: EGLConfig,
    attrib_list: *const EGLint,
) -> EGLSurface;
type FnEglDestroySurface = unsafe extern "C" fn(dpy: EGLDisplay, surface: EGLSurface) -> EGLBoolean;
type FnEglMakeCurrent = unsafe extern "C" fn(
    dpy: EGLDisplay,
    draw: EGLSurface,
    read: EGLSurface,
    ctx: EGLContext,
) -> EGLBoolean;
type FnEglSwapBuffers = unsafe extern "C" fn(dpy: EGLDisplay, surface: EGLSurface) -> EGLBoolean;
type FnEglSwapInterval = unsafe extern "C" fn(dpy: EGLDisplay, interval: EGLint) -> EGLBoolean;
type FnEglGetProcAddress = unsafe extern "C" fn(procname: *const c_char) -> *const c_void;

type FnWlEglWindowCreate =
    unsafe extern "C" fn(surface: *mut c_void, width: c_int, height: c_int) -> *mut c_void;
type FnWlEglWindowDestroy = unsafe extern "C" fn(egl_window: *mut c_void);
type FnWlEglWindowResize = unsafe extern "C" fn(
    egl_window: *mut c_void,
    width: c_int,
    height: c_int,
    dx: c_int,
    dy: c_int,
);

pub(crate) struct DlLibrary {
    handle: NonNull<c_void>,
    loaded_name: String,
}

impl DlLibrary {
    fn open_any(candidates: &[&str]) -> Result<Self, EglError> {
        if candidates.is_empty() {
            return Err(EglError::LibraryLoad {
                candidates: "<empty>".to_string(),
                detail: "no candidate library names provided".to_string(),
            });
        }

        let mut errors: Vec<String> = Vec::with_capacity(candidates.len());
        for &candidate in candidates {
            let trimmed = candidate.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(c_name) = CString::new(trimmed) else {
                errors.push(format!("{trimmed}: interior NUL byte"));
                continue;
            };

            // SAFETY: `dlerror()` clears any prior thread-local dynamic linker error string, and
            // `dlopen` receives a valid NUL-terminated `c_name` with `RTLD_NOW | RTLD_LOCAL`.
            let raw_handle = unsafe {
                let _ = libc::dlerror();
                libc::dlopen(c_name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL)
            };

            if let Some(handle) = NonNull::new(raw_handle) {
                return Ok(Self {
                    handle,
                    loaded_name: trimmed.to_string(),
                });
            }

            let err_msg = take_dlerror_string().unwrap_or_else(|| "dlopen returned NULL".into());
            errors.push(err_msg);
        }

        Err(EglError::LibraryLoad {
            candidates: candidates.join(", "),
            detail: errors.join("; "),
        })
    }

    fn load_symbol_ptr(
        &self,
        symbol: &'static str,
        c_symbol: &CStr,
    ) -> Result<*mut c_void, EglError> {
        // SAFETY: `self.handle` is a live `dlopen` handle and `c_symbol` is NUL-terminated.
        // We clear `dlerror()` immediately beforehand to distinguish NULL symbols from errors.
        let sym_ptr = unsafe {
            let _ = libc::dlerror();
            libc::dlsym(self.handle.as_ptr(), c_symbol.as_ptr())
        };

        if sym_ptr.is_null() {
            let detail = take_dlerror_string().unwrap_or_else(|| "symbol resolved to NULL".into());
            return Err(EglError::MissingSymbol {
                library: self.loaded_name.clone(),
                symbol,
                detail,
            });
        }
        Ok(sym_ptr)
    }

    fn try_load_symbol_ptr(&self, c_symbol: &CStr) -> Option<*mut c_void> {
        // SAFETY: `self.handle` is a live `dlopen` handle and `c_symbol` is NUL-terminated.
        let sym_ptr = unsafe {
            let _ = libc::dlerror();
            libc::dlsym(self.handle.as_ptr(), c_symbol.as_ptr())
        };
        let _ = take_dlerror_string();
        if sym_ptr.is_null() {
            None
        } else {
            Some(sym_ptr)
        }
    }
}

impl Drop for DlLibrary {
    fn drop(&mut self) {
        // SAFETY: `self.handle` was returned by a successful `libc::dlopen` call and is closed
        // exactly once when `DlLibrary` drops.
        unsafe {
            let _ = libc::dlclose(self.handle.as_ptr());
        }
    }
}

fn take_dlerror_string() -> Option<String> {
    // SAFETY: `dlerror()` returns either NULL or a thread-local NUL-terminated C string valid
    // until the next `dl*` call on the current thread; we copy it into an owned `String` immediately.
    unsafe {
        let err_ptr = libc::dlerror();
        if err_ptr.is_null() {
            None
        } else {
            Some(CStr::from_ptr(err_ptr).to_string_lossy().into_owned())
        }
    }
}

/// Dynamically loaded `libEGL` + `libwayland-egl` dispatch table.
///
/// Field declaration order guarantees `_wl_egl_lib` and `_egl_lib` drop (`dlclose`) last.
pub struct DynamicEglLibs {
    pub(crate) egl_get_error: FnEglGetError,
    pub(crate) egl_get_platform_display: Option<FnEglGetPlatformDisplay>,
    pub(crate) egl_get_platform_display_ext: Option<FnEglGetPlatformDisplayExt>,
    pub(crate) egl_get_display: FnEglGetDisplay,
    pub(crate) egl_initialize: FnEglInitialize,
    pub(crate) egl_terminate: FnEglTerminate,
    pub(crate) egl_bind_api: FnEglBindApi,
    pub(crate) egl_choose_config: FnEglChooseConfig,
    pub(crate) egl_create_context: FnEglCreateContext,
    pub(crate) egl_destroy_context: FnEglDestroyContext,
    pub(crate) egl_create_window_surface: FnEglCreateWindowSurface,
    pub(crate) egl_destroy_surface: FnEglDestroySurface,
    pub(crate) egl_make_current: FnEglMakeCurrent,
    pub(crate) egl_swap_buffers: FnEglSwapBuffers,
    pub(crate) egl_swap_interval: FnEglSwapInterval,
    pub(crate) egl_get_proc_address: FnEglGetProcAddress,

    pub(crate) wl_egl_window_create: FnWlEglWindowCreate,
    pub(crate) wl_egl_window_destroy: FnWlEglWindowDestroy,
    pub(crate) wl_egl_window_resize: FnWlEglWindowResize,
    #[cfg(test)]
    pub(crate) egl_create_pbuffer_surface: Option<FnEglCreatePbufferSurface>,

    pub(crate) _wl_egl_lib: Option<DlLibrary>,
    pub(crate) _egl_lib: Option<DlLibrary>,
}

impl core::fmt::Debug for DynamicEglLibs {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("DynamicEglLibs")
            .field("egl_lib", &self.loaded_egl_name())
            .field("wl_egl_lib", &self.loaded_wayland_egl_name())
            .field(
                "has_platform_display_1_5",
                &self.egl_get_platform_display.is_some(),
            )
            .finish()
    }
}

macro_rules! load_fn {
    ($lib:expr, $name:literal, $cstr:literal, $ty:ty) => {{
        let raw = $lib.load_symbol_ptr($name, $cstr)?;
        // SAFETY: `raw` is a non-null symbol address returned by `dlsym` for the exact C ABI
        // signature `$ty` defined by the Khronos EGL 1.5 / `wayland-egl-core.h` specification.
        unsafe { core::mem::transmute::<*mut c_void, $ty>(raw) }
    }};
}

impl DynamicEglLibs {
    /// Load standard system `libEGL.so.1` and `libwayland-egl.so.1` via `dlopen`.
    pub fn open_system() -> Result<Self, EglError> {
        Self::open_paths(DEFAULT_EGL_SONAMES, DEFAULT_WAYLAND_EGL_SONAMES)
    }

    /// Load `libEGL` and `libwayland-egl` from explicit candidate SONAMEs/paths via `dlopen`.
    pub fn open_paths(
        egl_candidates: &[&str],
        wl_egl_candidates: &[&str],
    ) -> Result<Self, EglError> {
        let egl_lib = DlLibrary::open_any(egl_candidates)?;
        let wl_egl_lib = DlLibrary::open_any(wl_egl_candidates)?;

        let egl_get_error = load_fn!(egl_lib, "eglGetError", c"eglGetError", FnEglGetError);
        let egl_get_display = load_fn!(egl_lib, "eglGetDisplay", c"eglGetDisplay", FnEglGetDisplay);
        let egl_initialize = load_fn!(egl_lib, "eglInitialize", c"eglInitialize", FnEglInitialize);
        let egl_terminate = load_fn!(egl_lib, "eglTerminate", c"eglTerminate", FnEglTerminate);
        let egl_bind_api = load_fn!(egl_lib, "eglBindAPI", c"eglBindAPI", FnEglBindApi);
        let egl_choose_config = load_fn!(
            egl_lib,
            "eglChooseConfig",
            c"eglChooseConfig",
            FnEglChooseConfig
        );
        let egl_create_context = load_fn!(
            egl_lib,
            "eglCreateContext",
            c"eglCreateContext",
            FnEglCreateContext
        );
        let egl_destroy_context = load_fn!(
            egl_lib,
            "eglDestroyContext",
            c"eglDestroyContext",
            FnEglDestroyContext
        );
        let egl_create_window_surface = load_fn!(
            egl_lib,
            "eglCreateWindowSurface",
            c"eglCreateWindowSurface",
            FnEglCreateWindowSurface
        );
        let egl_destroy_surface = load_fn!(
            egl_lib,
            "eglDestroySurface",
            c"eglDestroySurface",
            FnEglDestroySurface
        );
        let egl_make_current = load_fn!(
            egl_lib,
            "eglMakeCurrent",
            c"eglMakeCurrent",
            FnEglMakeCurrent
        );
        let egl_swap_buffers = load_fn!(
            egl_lib,
            "eglSwapBuffers",
            c"eglSwapBuffers",
            FnEglSwapBuffers
        );
        let egl_swap_interval = load_fn!(
            egl_lib,
            "eglSwapInterval",
            c"eglSwapInterval",
            FnEglSwapInterval
        );
        let egl_get_proc_address = load_fn!(
            egl_lib,
            "eglGetProcAddress",
            c"eglGetProcAddress",
            FnEglGetProcAddress
        );

        let platform_15_ptr = egl_lib
            .try_load_symbol_ptr(c"eglGetPlatformDisplay")
            .or_else(|| {
                // SAFETY: `egl_get_proc_address` takes a NUL-terminated ASCII symbol name.
                let p = unsafe { egl_get_proc_address(c"eglGetPlatformDisplay".as_ptr()) };
                if p.is_null() {
                    None
                } else {
                    Some(p.cast_mut())
                }
            });
        let egl_get_platform_display = platform_15_ptr.map(|ptr| {
            // SAFETY: `ptr` is non-null and matches the EGL 1.5 `eglGetPlatformDisplay` C signature.
            unsafe { core::mem::transmute::<*mut c_void, FnEglGetPlatformDisplay>(ptr) }
        });

        let platform_ext_ptr = egl_lib
            .try_load_symbol_ptr(c"eglGetPlatformDisplayEXT")
            .or_else(|| {
                // SAFETY: `egl_get_proc_address` takes a NUL-terminated ASCII symbol name.
                let p = unsafe { egl_get_proc_address(c"eglGetPlatformDisplayEXT".as_ptr()) };
                if p.is_null() {
                    None
                } else {
                    Some(p.cast_mut())
                }
            });
        let egl_get_platform_display_ext = platform_ext_ptr.map(|ptr| {
            // SAFETY: `ptr` is non-null and matches `EGL_EXT_platform_base` `eglGetPlatformDisplayEXT`.
            unsafe { core::mem::transmute::<*mut c_void, FnEglGetPlatformDisplayExt>(ptr) }
        });

        let wl_egl_window_create = load_fn!(
            wl_egl_lib,
            "wl_egl_window_create",
            c"wl_egl_window_create",
            FnWlEglWindowCreate
        );
        let wl_egl_window_destroy = load_fn!(
            wl_egl_lib,
            "wl_egl_window_destroy",
            c"wl_egl_window_destroy",
            FnWlEglWindowDestroy
        );
        let wl_egl_window_resize = load_fn!(
            wl_egl_lib,
            "wl_egl_window_resize",
            c"wl_egl_window_resize",
            FnWlEglWindowResize
        );

        #[cfg(test)]
        let egl_create_pbuffer_surface = egl_lib
            .try_load_symbol_ptr(c"eglCreatePbufferSurface")
            .map(|ptr| unsafe {
                core::mem::transmute::<*mut c_void, FnEglCreatePbufferSurface>(ptr)
            });

        Ok(Self {
            egl_get_error,
            egl_get_platform_display,
            egl_get_platform_display_ext,
            egl_get_display,
            egl_initialize,
            egl_terminate,
            egl_bind_api,
            egl_choose_config,
            egl_create_context,
            egl_destroy_context,
            egl_create_window_surface,
            egl_destroy_surface,
            egl_make_current,
            egl_swap_buffers,
            egl_swap_interval,
            egl_get_proc_address,
            wl_egl_window_create,
            wl_egl_window_destroy,
            wl_egl_window_resize,
            #[cfg(test)]
            egl_create_pbuffer_surface,
            _wl_egl_lib: Some(wl_egl_lib),
            _egl_lib: Some(egl_lib),
        })
    }

    /// SONAME that satisfied `libEGL`.
    pub fn loaded_egl_name(&self) -> &str {
        self._egl_lib
            .as_ref()
            .map_or("<mock-egl>", |lib| lib.loaded_name.as_str())
    }

    /// SONAME that satisfied `libwayland-egl`.
    pub fn loaded_wayland_egl_name(&self) -> &str {
        self._wl_egl_lib
            .as_ref()
            .map_or("<mock-wayland-egl>", |lib| lib.loaded_name.as_str())
    }

    /// Read the thread-local `eglGetError()` code.
    #[inline]
    pub(crate) fn last_error(&self) -> EGLint {
        // SAFETY: `eglGetError` takes no arguments and is safe to call on any thread once `libEGL` is loaded.
        unsafe { (self.egl_get_error)() }
    }

    /// Obtain an `EGLDisplay` for a raw Wayland `wl_display *` pointer using EGL 1.5
    /// `eglGetPlatformDisplay(EGL_PLATFORM_WAYLAND_KHR, ...)`, falling back cleanly to
    /// `eglGetPlatformDisplayEXT` and `eglGetDisplay`.
    ///
    /// # Safety
    /// `wl_display` must be a valid, non-null Wayland client `struct wl_display *` pointer.
    pub(crate) unsafe fn get_wayland_display(&self, wl_display: *mut c_void) -> EGLDisplay {
        if let Some(get_platform_15) = self.egl_get_platform_display {
            let dpy = get_platform_15(EGL_PLATFORM_WAYLAND_KHR, wl_display, core::ptr::null());
            if dpy != EGL_NO_DISPLAY {
                return dpy;
            }
        }
        if let Some(get_platform_ext) = self.egl_get_platform_display_ext {
            let dpy = get_platform_ext(EGL_PLATFORM_WAYLAND_KHR, wl_display, core::ptr::null());
            if dpy != EGL_NO_DISPLAY {
                return dpy;
            }
        }
        (self.egl_get_display)(wl_display)
    }

    /// Resolve an OpenGL ES procedure address by C string (`dlsym` on `libEGL` or `eglGetProcAddress`).
    pub(crate) fn get_gl_proc_address(&self, name: &CStr) -> *const c_void {
        // SAFETY: `name` is a valid NUL-terminated C string.
        let proc_ptr = unsafe { (self.egl_get_proc_address)(name.as_ptr()) };
        if !proc_ptr.is_null() {
            return proc_ptr;
        }
        self._egl_lib
            .as_ref()
            .and_then(|lib| lib.try_load_symbol_ptr(name))
            .map_or(core::ptr::null(), |p| p.cast_const())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nonexistent_egl_and_wayland_egl_libraries_return_structured_error_without_panic() {
        let err = DynamicEglLibs::open_paths(
            &["libkurocat_nonexistent_egl.so.99"],
            &["libkurocat_nonexistent_wlegl.so.99"],
        )
        .expect_err("nonexistent .so names must return Err");

        match &err {
            EglError::LibraryLoad { candidates, detail } => {
                assert!(candidates.contains("libkurocat_nonexistent_egl.so.99"));
                assert!(!detail.is_empty());
            }
            other => panic!("expected EglError::LibraryLoad, got {other:?}"),
        }

        let empty_err =
            DynamicEglLibs::open_paths(&[], &[]).expect_err("empty candidate list must return Err");
        assert!(matches!(empty_err, EglError::LibraryLoad { .. }));
    }
}
