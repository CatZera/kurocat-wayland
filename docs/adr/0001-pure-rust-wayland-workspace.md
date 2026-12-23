# Pure-Rust Native Wayland 7-Crate Workspace

We build `kurocat-wayland` from scratch as a 7-crate pure-Rust Cargo workspace built directly on `smithay-client-toolkit`, with zero GTK, WebKitGTK, or Tauri runtime dependencies.

## Considered Options

- **Minimal-patch fork of upstream Tauri v2 + GTK3 + WebKitGTK** (archived in `archive/tauri-phase1`): we built and tested this first, and dropped it because GTK3 lacks `wp_fractional_scale_v1`, Tauri/Tao pre-realizes `GtkWindow` forcing fragile reparenting hacks, WebKitGTK carries heavy memory and multi-process latency, and upstream's 17k-line `lib.rs` / 14k-line `main.ts` tightly couple Windows/macOS assumptions.
- **GTK4 + `gtk4-layer-shell` + WebKitGTK 6.0 thin shell**: fixes fractional scaling and reparenting, but still carries a WebKit runtime process and GTK runtime dependency.

## Consequences

- Upstream gameplay additions (fishing, cat cafe, piano hall, 3D wardrobe) are no longer auto-merged via git; instead, **Upstream Watch** tracks official protocol and feature changes so we port what fits Linux cleanly.
- Each domain concern (`core`, `visit`, `render`, `wayland`, `input`, `panel`, `app`) lives in its own focused crate with unit/integration tests that run headless without a display server.
