# Direct Surface Presentation, Analytic Hit-Mask, and `glow` + `wayland-egl` 3D

We refactor **PetRenderer** into a presentation-capable boundary where 2D renders via `tiny-skia` into `wl_shm` (`v0.1.0`) and 3D renders directly onto a transparent Wayland `wl_egl_window` via `glow` (OpenGL ES 3.0) + `gltf` (`v0.2.0`), while computing `wl_surface.set_input_region` click-through solely from a CPU **Analytic Hit-Mask** derived from **CatPose** geometry (< 10 µs, zero GPU readback).

## Considered Options

- **Phase 1 CPU-buffer `PetRenderer` with alpha-channel hit-mask + offscreen `wgpu` readback to `wl_shm`** (former ADR 0003): we built Phase 1 this way and dropped it for Phase 2 because forcing GPU 3D through CPU readback wastes bandwidth and stalls frames solely to build a coarse 8×8 click-through mask that analytic geometry already solves cleanly.
- **Direct Wayland `wgpu::Surface` (Vulkan / GLES)**: zero-`unsafe` rendering loop and modern WGSL, but pulls ~100–140 crates (`wgpu-core`, `wgpu-hal`, `naga`, `ash`), adds ~5–8 MB stripped binary size and higher resident Vulkan memory, and requires rewriting official KuroCat's GLSL fur/eye shaders into WGSL.
- **`three-d`, `rend3`, `Bevy` / `Fyrox`, or raw `ash`**: `three-d` is coupled to its own `glutin` window loop and fights `zwlr_layer_surface_v1`; `rend3` upstream maintenance stalled; `Bevy`/`Fyrox` are full game engines incompatible with a lightweight companion; raw `ash` demands ~2,000 lines of Vulkan swapchain boilerplate.

## Consequences

- `kurocat-wayland` coordinates surface lifecycle, fractional viewport destination, and **Analytic Hit-Mask** updates while letting the active **PetRenderer** own its backing presentation (`wl_shm` or `wl_egl_window` swapchain) without redundant `wl_surface.commit()` calls.
- `v0.2.0` 3D adds only ~10–15 crates (< 1 MB stripped) and translates official GLSL shaders nearly verbatim, while keeping `tiny-skia` 2D as the zero-GPU default and automatic runtime fallback when EGL/GLES3 is unavailable.
- Thin `unsafe` EGL context/window lifecycle code (~150 lines) is isolated in a single module with strict surface-destruction ordering on unmap/remap.
