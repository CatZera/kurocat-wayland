# Single Binary with On-Demand `iced` Panel Process

The application ships as a single Rust binary whose resident daemon runs pure `smithay-client-toolkit` (overlays, `evdev`, WebSocket visit client, D-Bus StatusNotifierItem tray, lightweight audio), spawning itself with `--panel` on demand to show a pure-Rust `iced` **Panel Process** connected over `$XDG_RUNTIME_DIR/kurocat-wayland.sock`.

## Considered Options

- **GTK4 (`gtk4-rs`) panel**: strong IME and theme integration, but reintroduces a GTK C runtime dependency.
- **Single-process `iced` + `iced_layershell`**: avoids Unix socket IPC, but keeps `iced`'s UI runtime permanently resident and restricts low-level control over `wl_pointer` grab dragging and pixel-exact `wl_surface.set_input_region`.

## Consequences

- Closing the Settings/Visit panel exits the `--panel` child process completely, returning resident memory to the lightweight `sctk` daemon.
- `iced` (`cosmic-text` + `winit`) provides native system CJK font fallback, Wayland fractional scaling, `fcitx5` text input, and freely resizable/pinnable panels without GTK.
