# Two-Layer Output Affinity and Optional Niri IPC Compositor Awareness

We separate multi-monitor placement and fullscreen/app avoidance into two layers: a compositor-agnostic Wayland `wl_output` manager implementing **Output Affinity** (persisted in official `displayId`), plus an optional `$NIRI_SOCKET` **Compositor Awareness** adapter that streams Niri JSON events to temporarily unmap the **Overlay Surface** at 0 FPS on fullscreen, overview, or user-configured `app_id` matches.

## Considered Options

- **Rely exclusively on `zwlr_layer_shell_v1` (`Layer::Top` vs `Layer::Overlay`)**: portable, but cannot detect Niri Overview or specific `app_id` games/apps and continues ticking/rendering even while covered.
- **Bind multi-monitor and fullscreen tightly to the `niri-ipc` crate**: couples `kurocat-wayland` to Niri and risks strict enum deserialization failures across Niri version skew (e.g. Niri `26.04` adding new IPC variants).

## Consequences

- Multi-monitor output selection, hot-unplug fallback without overwriting `displayId`, and automatic return on reconnect work across all Wayland compositors.
- On Niri, a lightweight tolerant JSON socket listener activates automatically when `$NIRI_SOCKET` is present and degrades silently everywhere else, adding zero external crate bloat and cutting hidden render cost to 0 FPS.
