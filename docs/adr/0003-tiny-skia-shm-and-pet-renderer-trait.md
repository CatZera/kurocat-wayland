# `tiny-skia` SHM Rendering Behind `PetRenderer` Trait

Phase 1 renders 2D pets, keyboards, bubbles, and **Guest Typing Feedback** using `tiny-skia` into Wayland `wl_shm` buffers behind a `PetRenderer` trait, using the rendered alpha channel directly to compute pixel-exact `wl_surface.set_input_region` click-through masks.

## Considered Options

- **`wgpu` GPU rendering from Day 1**: adds Vulkan/EGL surface initialization complexity, higher resident VRAM, GPU-driver edge cases (NVIDIA/VMs), and GPU readback overhead for hit-testing, while offering little benefit for a ~3 MB RGBA 2D pet canvas.

## Consequences

- Rendering behaves identically across Intel, AMD, NVIDIA, and VM compositors with low resident RAM (~15–25 MB) and zero GPU readback latency for transparent click-through.
- Keeping geometry and animation state behind `PetRenderer` allows adding a `wgpu` 3D renderer in Phase 2 without touching `kurocat-wayland`, `kurocat-visit`, or `kurocat-input`.
