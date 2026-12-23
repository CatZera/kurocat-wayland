# Native Wayland Input, `text-input-v3` IME, and Auto-Probed 1:1 Dragging

Global key/mouse capture uses Linux `evdev` paired with `xkbcommon` (honoring system XKB options such as `ctrl:nocaps`), inline chat on an **Overlay Surface** uses native `zwp_text_input_v3` (with a quick chat box in the **Panel Process** as fallback), and layer dragging auto-probes **Grab Coordinate Mode** (`FixedGrabOrigin` on Niri/Smithay vs `LiveSurfaceOrigin` on wlroots) for 1:1 cursor tracking.

## Consequences

- Eliminates the runaway positive-feedback jump observed during Tauri/Niri testing where Smithay keeps `wl_pointer.motion` fixed to the grab-start origin while margins move.
- Works cleanly on both `wlr-layer-shell` compositors and GNOME Wayland (**Graceful Fallback** to `xdg_toplevel`, which uses compositor-native `xdg_toplevel.move()`).
- Global `evdev` remains optional with clear permission guidance (`input` group / ACL) so the app still runs cleanly without elevated privileges.
