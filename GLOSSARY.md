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

**PetRenderer**:
The rendering trait separating pet visual drawing and pixel-alpha hit-mask generation from Wayland presentation, implemented by `tiny-skia` 2D in Phase 1 and extensible to `wgpu` 3D in Phase 2.
_Avoid_: Canvas engine, WebGL backend

**Grab Coordinate Mode**:
How a Wayland compositor reports `wl_pointer.motion` coordinates during an implicit button-1 drag on an **Overlay Surface**—either `FixedGrabOrigin` (Niri/Smithay, relative to drag-start margin) or `LiveSurfaceOrigin` (wlroots, relative to live margin).
_Avoid_: Drag hack, margin offset mode

**Drop-In Profile**:
Lossless sharing of `~/.config/kuro-cat-pet/settings.json` and `.client-uid` with official KuroCat via `#[serde(flatten)]` preservation of unknown fields, without touching Phase 2 data files.
_Avoid_: Separate profile, config migration

**Guest Typing Feedback**:
A local-only, user-toggleable visual indicator on a visiting friend's **Overlay Surface** (auto-fading badge plus subtle paw-tap motion in prop-free `pure` mode) driven by official `v_key` events with zero wire-protocol changes.
_Avoid_: Typing status, remote typing indicator

**Upstream Watch**:
The scheduled GitHub Actions monitor that inspects `qianyiai/KuroCat` `main` four times daily for protocol, profile, or feature changes and reports exclusively to a dedicated Feishu custom bot webhook.
_Avoid_: Auto-sync, upstream PR bot
