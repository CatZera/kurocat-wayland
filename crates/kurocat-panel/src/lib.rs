//! On-demand pure-Rust `iced` `Panel Process` (`--panel`) and Unix domain socket IPC
//! (`$XDG_RUNTIME_DIR/kurocat-wayland.sock`) for `kurocat-wayland` (ADR 0004).
//!
//! Provides:
//! - [`ipc`]: Newline-delimited JSON protocol (`DaemonToPanel` / `PanelToDaemon`),
//!   [`PanelIpcServer`] (hosted by the resident daemon), and [`PanelIpcClient`]
//!   (used by the on-demand `--panel` child process).
//! - [`state`]: Pure, headless reducer ([`PanelModel::update`]) covering tab switching,
//!   pin toggle & blur auto-hide suppression, `>= 4px` resize thresholding & clamping
//!   (`260..=720` x `360..=1100`), Settings/Visit controls, status banners, and live
//!   [`kurocat_core::ipc::DaemonSnapshot`] synchronization.
//! - [`ui`]: Responsive `iced` card UI (`tiny-skia` + `cosmic-text` CJK + Wayland `winit`)
//!   with [`run_panel_process`] entry point.

pub mod ipc;
pub mod scroll_opt;
pub mod state;
pub mod ui;

pub use ipc::{
    default_socket_path, DaemonToPanel, DoorPolicy, IpcError, PanelIpcClient, PanelIpcEvent,
    PanelIpcSender, PanelIpcServer, PanelToDaemon, EXTRA_KEY_VISIT_DOOR_POLICY, MAX_IPC_LINE_BYTES,
};
pub use scroll_opt::{
    coalesced_scroll_viewport, normalize_wayland_pixel_scroll, sanitize_scale_factor, scroll_opt,
    ScrollOptWrapper,
};
pub use state::{
    clamp_panel_size, format_output_scale, initial_panel_size, normalize_friend_uid_input,
    ActiveSliderDrag, BannerTone, CompositorAwarenessUiStatus, MonitorOption, PanelEffect,
    PanelMessage, PanelModel, PanelTab, PanelThemeMode, StatusBanner, StatusBannerKind,
    COMPACT_LAYOUT_WIDTH_PX, DEFAULT_PANEL_HEIGHT, DEFAULT_PANEL_WIDTH, MAX_CHAT_INPUT_CHARS,
    MAX_VISIT_NICK_CHARS, PANEL_COMPANION_PROPS, PANEL_DOCK_MODES, PANEL_EXPRESSIONS,
    PANEL_KEYBOARD_ORIENTATIONS, PANEL_RENDER_MODES, PANEL_TAIL_KEY_MODES, PANEL_WARDROBE_SLOTS,
    RESIZE_PERSIST_THRESHOLD_PX,
};
pub use ui::{render_panel, run_panel_process, run_panel_process_with_tab, PanelError};
