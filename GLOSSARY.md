# KuroCat Wayland

A pure-Rust, Wayland-native Linux desktop companion that stays 100% wire-compatible with official KuroCat online visits and local user profiles.

## Language

**Overlay Surface**:
A borderless, transparent Wayland `zwlr_layer_surface_v1` surface hosting the main pet or visiting guest cat, with pixel-exact `wl_surface.set_input_region` click-through and native `wp_fractional_scale_v1` rendering.
_Avoid_: Layer window, widget overlay, HUD window

**Graceful Fallback**:
Automatic fallback from an **Overlay Surface** to a borderless transparent `xdg_toplevel` window when the compositor does not advertise `zwlr_layer_shell_v1` (such as GNOME Wayland).
_Avoid_: X11 fallback, XWayland mode, degraded mode

**Panel Process**:
An on-demand `--panel` child instance of the single binary running an `iced` utility window (Settings and Visit management) over a local Unix socket, exiting cleanly when closed so zero UI memory stays resident.
_Avoid_: Side menu, popover, webview settings

**CatPose**:
The deterministic, renderer-agnostic animation posture (deformable spine curve, spring-driven head/ear/eye/paw/tail state, and micro-expressions) produced by the pet state machine and consumed identically by both 2D and 3D renderers.
_Avoid_: Frame state, render params, animation struct

**Analytic Hit-Mask**:
The compact Wayland `wl_surface.set_input_region` click-through mask rasterized on CPU directly from **CatPose** geometry rather than reading back rendered pixels, working identically across `wl_shm` and GPU surfaces.
_Avoid_: Alpha readback, pixel mask, bounding box hit test

**PetRenderer**:
The presentation-capable rendering boundary that draws a **CatPose** directly onto an **Overlay Surface**—via `tiny-skia` `wl_shm` in 2D or direct `glow` + `wayland-egl` OpenGL ES 3.0 in 3D—while click-through stays decoupled in the **Analytic Hit-Mask**.
_Avoid_: Canvas engine, WebGL backend, pixel-buffer renderer

**Grab Coordinate Mode**:
How a Wayland compositor reports `wl_pointer.motion` coordinates during an implicit button-1 drag on an **Overlay Surface**—either `FixedGrabOrigin` (Niri/Smithay, relative to drag-start margin) or `LiveSurfaceOrigin` (wlroots, relative to live margin).
_Avoid_: Drag hack, margin offset mode

**Output Affinity**:
The user's optional persistent monitor binding (`displayId`) for an **Overlay Surface**—auto-following the focused output when unset, temporarily falling back on disconnect without overwriting the saved binding, and returning automatically on reconnect.
_Avoid_: Monitor lock, screen index, display pin

**Compositor Awareness**:
Optional compositor-specific IPC integration (starting with Niri `$NIRI_SOCKET` `event-stream`) that detects fullscreen windows, overview mode, and user-configured hidden apps to temporarily unmap the **Overlay Surface** at 0 FPS and restore it cleanly afterward.
_Avoid_: Window sniffer, game mode hack, active-window poller

**Drop-In Profile**:
Lossless sharing of `~/.config/kuro-cat-pet/settings.json`, `.client-uid`, and (`v0.2.0`+) `wardrobe.json` with official KuroCat via `#[serde(flatten)]` preservation of unknown fields, without touching unimplemented mini-game data files.
_Avoid_: Separate profile, config migration

**Wardrobe Loadout**:
The user's equipped 3D accessories (`headTop`, `face`, `neck`, `headset`, slot colors, and anchor transforms) persisted losslessly in `~/.config/kuro-cat-pet/wardrobe.json` alongside heavy `.glb` packages in `wardrobe-accessories/`.
_Avoid_: Skin config, hat list, cosmetic state

**Overlay Quad**:
The on-demand premultiplied RGBA texture rasterized via `tiny-skia` and composited over the 3D framebuffer only when speech bubbles, inline chat, floating key bubbles, name tags, or **Guest Typing Feedback** are active, keeping idle 3D frames at zero text/CPU overhead.
_Avoid_: 3D UI layer, HUD canvas, text mesh

**Guest Typing Feedback**:
A local-only, user-toggleable visual indicator on a visiting friend's **Overlay Surface** (auto-fading badge plus subtle paw-tap motion in prop-free `pure` mode) driven by official `v_key` events with zero wire-protocol changes.
_Avoid_: Typing status, remote typing indicator

**Upstream Watch**:
The daily (`09:00 Asia/Shanghai`) Antigravity Cloud Automation monitor (with manual `workflow_dispatch` GitHub Actions fallback) that inspects `qianyiai/KuroCat` GitHub Releases and `main` code diffs for Visit wire-protocol, **Drop-In Profile**, or feature changes, stays silent when idle, and posts plain-language Chinese digests exclusively to a dedicated Feishu custom bot webhook.
_Avoid_: Auto-sync, upstream PR bot
