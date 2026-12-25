# Domain Map — `kurocat-wayland`

Single-context repository structured as a 7-crate Rust Cargo workspace so each concern stays small, testable, and free of monolithic cross-platform coupling.

## Workspace Crates

- `crates/kurocat-core`: **Drop-In Profile** (`~/.config/kuro-cat-pet/` with `#[serde(flatten)]` preservation), pet/visit state machine, deterministic `CatRig` / **CatPose** animation solver, breed palettes, and pure domain logic.
- `crates/kurocat-visit`: Official `wss://*.kurocat.org` Visit WebSocket protocol client (async, transport-only, UI-agnostic).
- `crates/kurocat-render`: Presentation-capable **PetRenderer** boundary (`tiny-skia` 2D `wl_shm` in `v0.1.0`, `glow` + `wayland-egl` OpenGL ES 3.0 3D + `.glb` accessories in `v0.2.0`) and CPU **Analytic Hit-Mask** generation from **CatPose**.
- `crates/kurocat-wayland`: `smithay-client-toolkit` native Wayland shell (`zwlr_layer_surface_v1` **Overlay Surface**, `xdg_toplevel` **Graceful Fallback**, `wp_fractional_scale_v1`, `wp_viewporter`, `zwp_text_input_v3`, auto-probed **Grab Coordinate Mode** 1:1 dragging, **Output Affinity**, and optional Niri **Compositor Awareness**).
- `crates/kurocat-input`: Linux `evdev` + `xkbcommon` global keyboard/mouse and hotkey listener (honoring XKB options such as `ctrl:nocaps`).
- `crates/kurocat-panel`: `iced` pure-Rust **Panel Process** (`--panel`) for Settings and Visit management, communicating with the daemon over a local Unix socket (`$XDG_RUNTIME_DIR/kurocat-wayland.sock`).
- `crates/kurocat-app`: Single-binary entry point, native D-Bus StatusNotifierItem tray (`ksni`), lightweight native audio, and runtime orchestration.

## Reference Source (Read-Only)

- Official upstream `qianyiai/KuroCat` (`upstream/main`) and our archived Tauri Phase 1 exploration (`archive/tauri-phase1`) serve solely as read-only references for protocol schemas, breed palettes, and **Upstream Watch** monitoring.
