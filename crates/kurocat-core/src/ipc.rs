//! Shared IPC command and snapshot types exchanged between the resident daemon
//! (`kurocat-app` / `kurocat-wayland`) and the on-demand `Panel Process` (`kurocat-panel`)
//! over `$XDG_RUNTIME_DIR/kurocat-wayland.sock`.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::animation::PetExpression;
use crate::profile::{KeyboardOrientation, ProfileSettings, RenderMode, TailKeyMode};
use crate::state::{CompanionProp, GuestDockMode};
use crate::wardrobe::{WardrobeSlot, WardrobeState, WardrobeTransform};

/// Default Unix domain socket filename inside `$XDG_RUNTIME_DIR`.
pub const IPC_SOCKET_FILE_NAME: &str = "kurocat-wayland.sock";

#[cfg(unix)]
fn effective_uid() -> u32 {
    // SAFETY: `geteuid(2)` is a thread-safe POSIX syscall with no arguments or preconditions.
    unsafe { libc::geteuid() }
}

#[cfg(not(unix))]
fn effective_uid() -> u32 {
    0
}

pub(crate) fn resolve_ipc_socket_path(xdg_runtime_dir: Option<&str>, euid: u32) -> PathBuf {
    if let Some(runtime_dir) = xdg_runtime_dir {
        let trimmed = runtime_dir.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join(IPC_SOCKET_FILE_NAME);
        }
    }
    PathBuf::from("/tmp").join(format!("kurocat-wayland-{euid}.sock"))
}

/// Resolve the default Unix socket path for daemon <-> `Panel Process` IPC.
pub fn default_ipc_socket_path() -> PathBuf {
    resolve_ipc_socket_path(
        std::env::var("XDG_RUNTIME_DIR").ok().as_deref(),
        effective_uid(),
    )
}

/// Target top-level tab when spawning `--panel --tab <tab>` or switching an active
/// `Panel Process` tab over Unix socket IPC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PanelTabTarget {
    #[default]
    Settings,
    Wardrobe,
    Visit,
}

impl PanelTabTarget {
    /// All selectable top-level `Panel Process` tabs in UI order.
    pub const ALL: [Self; 3] = [Self::Settings, Self::Wardrobe, Self::Visit];

    /// Canonical CLI / wire identifier (`"settings" | "wardrobe" | "visit"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Settings => "settings",
            Self::Wardrobe => "wardrobe",
            Self::Visit => "visit",
        }
    }

    /// Parse a case-insensitive CLI / wire tab string (`"settings"`, `"wardrobe"`, `"visit"`).
    pub fn from_arg_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "settings" => Some(Self::Settings),
            "wardrobe" => Some(Self::Wardrobe),
            "visit" => Some(Self::Visit),
            _ => None,
        }
    }
}

impl std::fmt::Display for PanelTabTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for PanelTabTarget {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::from_arg_str(s).ok_or_else(|| {
            format!("invalid panel tab `{s}` (expected `settings`, `wardrobe`, or `visit`)")
        })
    }
}

/// Active Wayland presentation mode of the pet window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum OverlayMode {
    /// Native `zwlr_layer_surface_v1` `Overlay Surface`.
    #[default]
    OverlaySurface,
    /// Automatic `xdg_toplevel` `Graceful Fallback` when `zwlr_layer_shell_v1` is unavailable.
    GracefulFallback,
}

/// Detected compositor pointer-motion behavior during an `Overlay Surface` button-1 drag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum GrabCoordinateMode {
    #[default]
    Unprobed,
    /// Smithay/Niri: `wl_pointer.motion` stays relative to drag-start surface origin.
    FixedGrabOrigin,
    /// wlroots: `wl_pointer.motion` reflects live updated layer margins.
    LiveSurfaceOrigin,
    /// `Graceful Fallback` `xdg_toplevel.move()` managed directly by the compositor.
    CompositorToplevelMove,
}

/// Active runtime `Compositor Awareness` backend (ADR 0009, ADR 0012).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CompositorAwarenessBackend {
    /// Standard Wayland mode without foreign-toplevel or `$NIRI_SOCKET` state
    /// (e.g. KDE Plasma 6 `wlr-layer-shell` `Layer::Top` fullscreen yield or GNOME `Graceful Fallback`).
    #[default]
    None,
    /// Niri `$NIRI_SOCKET` IPC `EventStream` (per-output fullscreen, Overview, and workspace-accurate `app_id` 0-FPS hide).
    NiriIpc,
    /// Wayland `zwlr_foreign_toplevel_management_v1` (Hyprland, Sway, River, LabWC: per-output fullscreen and focused `app_id` 0-FPS hide).
    ForeignToplevel,
}

impl CompositorAwarenessBackend {
    /// Returns `true` when 0-FPS `Compositor Awareness` (`NiriIpc` or `ForeignToplevel`) is active.
    #[inline]
    pub const fn is_active(self) -> bool {
        !matches!(self, Self::None)
    }

    /// Returns `true` when the active backend exposes compositor Overview state (`NiriIpc` only).
    #[inline]
    pub const fn supports_overview_hide(self) -> bool {
        matches!(self, Self::NiriIpc)
    }

    /// Returns `true` when 0-FPS `app_id` hiding (`niriHideAppIds`) is actively evaluated at runtime.
    #[inline]
    pub const fn supports_app_id_hide(self) -> bool {
        matches!(self, Self::NiriIpc | Self::ForeignToplevel)
    }
}

/// Transport connection status of the Visit WebSocket client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum VisitConnectionState {
    #[default]
    Offline,
    Connecting,
    Online,
    Reconnecting,
}

/// High-level Visit room / knocking phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum VisitSessionPhase {
    #[default]
    Idle,
    OutgoingKnock,
    IncomingKnock,
    Visiting,
}

/// Lightweight friend or peer summary shown in the `Panel Process` Visit tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisitFriendSummary {
    pub uid: String,
    pub nick: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remark: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub breed: Option<String>,
    #[serde(default)]
    pub online: bool,
}

/// Incoming asynchronous UID friend request awaiting Accept / Decline in the `Panel Process`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingFriendRequest {
    pub req_id: String,
    pub from_uid: String,
    pub from_nick: String,
    #[serde(default)]
    pub note: String,
}

/// Snapshot of online Visit state surfaced by the daemon to the `Panel Process`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct VisitStatusSummary {
    pub my_uid: String,
    pub my_nick: String,
    pub connection: VisitConnectionState,
    pub phase: VisitSessionPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtt_ms: Option<u32>,
    pub online_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_guest_uid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_guest_nick: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_guest_breed: Option<String>,
    pub dock_mode: GuestDockMode,
    pub my_prop: CompanionProp,
    pub guest_prop: CompanionProp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incoming_knock_from: Option<VisitFriendSummary>,
    #[serde(default)]
    pub pending_friend_requests: Vec<PendingFriendRequest>,
    #[serde(default)]
    pub friends: Vec<VisitFriendSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
}

/// Metadata for a connected Wayland `wl_output` advertised to `DaemonCore` and the `Panel Process`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConnectedOutput {
    /// Wayland connector identifier (e.g. `"eDP-1"`, `"DP-2"`), matching `ProfileSettings::display_id`.
    pub name: String,
    /// Optional human-readable monitor description / make & model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Logical width in compositor coordinates (`> 0`).
    pub logical_width: u32,
    /// Logical height in compositor coordinates (`> 0`).
    pub logical_height: u32,
    /// Effective output scale factor (e.g. `1.0`, `1.5`, `2.0`, `2.6667`).
    pub scale: f64,
}

fn default_true() -> bool {
    true
}

/// Full daemon state snapshot sent to the `Panel Process` on connect and state updates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DaemonSnapshot {
    pub settings: ProfileSettings,
    pub paused: bool,
    /// Whether the desktop pet `Overlay Surface`s are currently visible (`true` by default).
    #[serde(default = "default_true")]
    pub pet_visible: bool,
    /// Active persistent facial expression on the host pet (`Neutral` by default).
    #[serde(default)]
    pub active_expression: PetExpression,
    pub overlay_mode: OverlayMode,
    /// Active runtime `PetRenderer` backend (`"2d"` CPU `tiny-skia` or `"3d"` EGL/GLES 3.0).
    #[serde(default)]
    pub active_render_mode: RenderMode,
    /// Non-empty diagnostic notice when `"3d"` fell back silently to `"2d"` (`dlopen`/EGL/GLES 3.0 failure).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub render_fallback_notice: Option<String>,
    pub grab_coordinate_mode: GrabCoordinateMode,
    pub global_input_active: bool,
    /// Connected Wayland `wl_output`s available for `Output Affinity` selection.
    #[serde(default)]
    pub connected_outputs: Vec<ConnectedOutput>,
    /// Connector name of the `wl_output` currently hosting the primary `Overlay Surface`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_output: Option<String>,
    /// `true` when optional 0-FPS `Compositor Awareness` (`$NIRI_SOCKET` or `zwlr_foreign_toplevel_management_v1`) is active.
    #[serde(default)]
    pub compositor_awareness_active: bool,
    /// Detected `Compositor Awareness` backend (`none` | `niri_ipc` | `foreign_toplevel`),
    /// with strict `$NIRI_SOCKET` (`niri_ipc`) priority over `zwlr_foreign_toplevel_management_v1` (`foreign_toplevel`).
    #[serde(default)]
    pub compositor_awareness_backend: CompositorAwarenessBackend,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_notice: Option<String>,
    /// Non-fatal diagnostic or feedback notice from the most recent Wardrobe `.glb` import/remove action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wardrobe_notice: Option<String>,
    /// Active **Wardrobe Loadout** (`wardrobe.json`) synchronized between daemon and `Panel Process`.
    #[serde(default)]
    pub wardrobe: WardrobeState,
    pub visit: VisitStatusSummary,
}

impl DaemonSnapshot {
    /// Effective `Compositor Awareness` backend, honoring legacy snapshots that only set
    /// `compositor_awareness_active = true` without an explicit `compositor_awareness_backend`.
    #[inline]
    pub const fn effective_compositor_awareness_backend(&self) -> CompositorAwarenessBackend {
        match self.compositor_awareness_backend {
            CompositorAwarenessBackend::None if self.compositor_awareness_active => {
                CompositorAwarenessBackend::NiriIpc
            }
            other => other,
        }
    }

    /// Returns `true` when Niri `$NIRI_SOCKET` `Compositor Awareness` is the active backend.
    #[inline]
    pub const fn niri_awareness_available(&self) -> bool {
        matches!(
            self.effective_compositor_awareness_backend(),
            CompositorAwarenessBackend::NiriIpc
        )
    }

    /// Returns `true` when `settings.display_id` is set to a connector name that is not currently
    /// present in `connected_outputs` (indicating temporary hot-unplug fallback).
    pub fn is_saved_output_offline(&self) -> bool {
        let Some(saved) = self
            .settings
            .display_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return false;
        };
        !self.connected_outputs.iter().any(|out| out.name == saved)
    }
}

impl Default for DaemonSnapshot {
    fn default() -> Self {
        Self {
            settings: ProfileSettings::default(),
            paused: false,
            pet_visible: true,
            active_expression: PetExpression::Neutral,
            overlay_mode: OverlayMode::OverlaySurface,
            active_render_mode: RenderMode::TwoD,
            render_fallback_notice: None,
            grab_coordinate_mode: GrabCoordinateMode::Unprobed,
            global_input_active: false,
            connected_outputs: Vec::new(),
            active_output: None,
            compositor_awareness_active: false,
            compositor_awareness_backend: CompositorAwarenessBackend::None,
            status_notice: None,
            wardrobe_notice: None,
            wardrobe: WardrobeState::default(),
            visit: VisitStatusSummary::default(),
        }
    }
}

/// Command sent from the `Panel Process` (`--panel`) to the resident daemon over IPC.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum PanelCommand {
    GetSnapshot,
    UpdateSettings {
        settings: Box<ProfileSettings>,
    },
    SetOutputAffinity {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display_id: Option<String>,
    },
    SetNiriAwarenessConfig {
        hide_on_overview: bool,
        #[serde(default)]
        hide_app_ids: Vec<String>,
    },
    SetBreed {
        breed: String,
    },
    SetScale {
        scale: f64,
    },
    SetOpacity {
        opacity: f64,
    },
    SetPaused {
        paused: bool,
    },
    SetClickThroughLocked {
        locked: bool,
    },
    SetSoundConfig {
        sound_enabled: bool,
        typing_sound_enabled: bool,
        idle_purr_enabled: bool,
        sound_muted: bool,
        sound_volume: f64,
    },
    SetPauseHotkey {
        hotkey: String,
    },
    SetMenuGeometry {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<f64>,
        pinned: bool,
    },
    SetVisitGuestShowTyping {
        enabled: bool,
    },
    SetHoverFadeMode {
        enabled: bool,
    },
    SetAutostart {
        enabled: bool,
    },
    SetKeyboardOrientation {
        orientation: KeyboardOrientation,
    },
    SetRenderMode {
        mode: RenderMode,
    },
    SetPlushFur3d {
        enabled: bool,
    },
    SetTailKeyMode {
        mode: TailKeyMode,
    },
    SetPetVisible {
        visible: bool,
    },
    OpenInlineChat {
        #[serde(default)]
        guest: bool,
    },
    SetExpression {
        expression: PetExpression,
    },
    EquipWardrobeSlot {
        slot: WardrobeSlot,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item_id: Option<String>,
    },
    SetWardrobeHeadset {
        enabled: bool,
    },
    SetWardrobeSlotColor {
        slot: WardrobeSlot,
        color: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        accent: Option<String>,
    },
    SetWardrobeTransform {
        slot: WardrobeSlot,
        transform: WardrobeTransform,
    },
    ResetWardrobeSlot {
        slot: WardrobeSlot,
    },
    ImportWardrobeGlb {
        path: String,
        slot: WardrobeSlot,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    ImportWardrobeSticker {
        path: String,
        slot: WardrobeSlot,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    RemoveWardrobeAccessory {
        item_id: String,
    },
    VisitConnect,
    VisitDisconnect,
    VisitUpdateNick {
        nick: String,
    },
    VisitKnock {
        target_uid: String,
    },
    VisitCancelKnock,
    VisitReplyKnock {
        accept: bool,
    },
    VisitLeave,
    VisitSetDockMode {
        mode: GuestDockMode,
    },
    VisitSetProp {
        prop: CompanionProp,
    },
    VisitSendChat {
        text: String,
    },
    VisitSaveFriend {
        uid: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        nick: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        remark: Option<String>,
    },
    VisitSendFriendRequest {
        target_uid: String,
        #[serde(default)]
        note: String,
    },
    VisitReplyFriendRequest {
        req_id: String,
        from_uid: String,
        accept: bool,
    },
    VisitRemoveFriend {
        uid: String,
    },
    VisitRefreshFriends,
    FlushPendingSaves,
    QuitDaemon,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_commands_and_daemon_snapshot_round_trip_as_json() {
        let commands = vec![
            PanelCommand::GetSnapshot,
            PanelCommand::SetOutputAffinity {
                display_id: Some("DP-2".to_string()),
            },
            PanelCommand::SetOutputAffinity { display_id: None },
            PanelCommand::SetNiriAwarenessConfig {
                hide_on_overview: false,
                hide_app_ids: vec!["mpv".to_string(), "obs".to_string()],
            },
            PanelCommand::SetBreed {
                breed: "ragdoll".to_string(),
            },
            PanelCommand::SetScale { scale: 1.4 },
            PanelCommand::SetVisitGuestShowTyping { enabled: false },
            PanelCommand::SetHoverFadeMode { enabled: true },
            PanelCommand::SetAutostart { enabled: true },
            PanelCommand::SetKeyboardOrientation {
                orientation: KeyboardOrientation::Viewer,
            },
            PanelCommand::SetRenderMode {
                mode: RenderMode::ThreeD,
            },
            PanelCommand::SetPlushFur3d { enabled: false },
            PanelCommand::SetPlushFur3d { enabled: true },
            PanelCommand::SetTailKeyMode {
                mode: TailKeyMode::Edge,
            },
            PanelCommand::SetPetVisible { visible: false },
            PanelCommand::OpenInlineChat { guest: true },
            PanelCommand::EquipWardrobeSlot {
                slot: WardrobeSlot::HeadTop,
                item_id: Some("witch-hat".to_string()),
            },
            PanelCommand::EquipWardrobeSlot {
                slot: WardrobeSlot::Face,
                item_id: None,
            },
            PanelCommand::SetWardrobeHeadset { enabled: true },
            PanelCommand::SetWardrobeSlotColor {
                slot: WardrobeSlot::Neck,
                color: "#d93b48".to_string(),
                accent: Some("#f5c842".to_string()),
            },
            PanelCommand::SetWardrobeTransform {
                slot: WardrobeSlot::HeadTop,
                transform: WardrobeTransform::new(0.15, -0.08, 1.2),
            },
            PanelCommand::ResetWardrobeSlot {
                slot: WardrobeSlot::HeadTop,
            },
            PanelCommand::ImportWardrobeGlb {
                path: "/tmp/star_crown.glb".to_string(),
                slot: WardrobeSlot::HeadTop,
                name: Some("星光皇冠".to_string()),
            },
            PanelCommand::ImportWardrobeSticker {
                path: "/tmp/sakura_ribbon.png".to_string(),
                slot: WardrobeSlot::Neck,
                name: Some("樱花丝带".to_string()),
            },
            PanelCommand::RemoveWardrobeAccessory {
                item_id: "acc-3d-headTop-community:glb-star-12345678".to_string(),
            },
            PanelCommand::SetMenuGeometry {
                width: Some(460.0),
                height: Some(680.0),
                pinned: true,
            },
            PanelCommand::VisitKnock {
                target_uid: "KC-7K9M3P2".to_string(),
            },
            PanelCommand::VisitSetDockMode {
                mode: GuestDockMode::StackHostTop,
            },
            PanelCommand::VisitSetProp {
                prop: CompanionProp::Pure,
            },
            PanelCommand::VisitSendChat {
                text: "下午好呀！".to_string(),
            },
            PanelCommand::VisitSendFriendRequest {
                target_uid: "KC-9P4Q2W8".to_string(),
                note: "一起云自习".to_string(),
            },
            PanelCommand::VisitReplyFriendRequest {
                req_id: "req-42".to_string(),
                from_uid: "KC-9P4Q2W8".to_string(),
                accept: true,
            },
            PanelCommand::UpdateSettings {
                settings: Box::new(ProfileSettings::default()),
            },
            PanelCommand::FlushPendingSaves,
        ];

        for cmd in commands {
            let line = serde_json::to_string(&cmd).expect("serialize command");
            let decoded: PanelCommand = serde_json::from_str(&line).expect("deserialize command");
            assert_eq!(decoded, cmd);
        }

        let snapshot = DaemonSnapshot {
            overlay_mode: OverlayMode::GracefulFallback,
            active_render_mode: RenderMode::TwoD,
            render_fallback_notice: Some("EGL unavailable; using 2D fallback".to_string()),
            grab_coordinate_mode: GrabCoordinateMode::CompositorToplevelMove,
            connected_outputs: vec![
                ConnectedOutput {
                    name: "eDP-1".to_string(),
                    description: Some("Built-in Display".to_string()),
                    logical_width: 1440,
                    logical_height: 900,
                    scale: 2.6667,
                },
                ConnectedOutput {
                    name: "DP-2".to_string(),
                    description: None,
                    logical_width: 2560,
                    logical_height: 1440,
                    scale: 1.0,
                },
            ],
            active_output: Some("DP-2".to_string()),
            compositor_awareness_active: true,
            compositor_awareness_backend: CompositorAwarenessBackend::ForeignToplevel,
            status_notice: Some("Running in xdg_toplevel Graceful Fallback".to_string()),
            visit: VisitStatusSummary {
                my_uid: "KC-7K9M3P2".to_string(),
                my_nick: "小黑".to_string(),
                connection: VisitConnectionState::Online,
                pending_friend_requests: vec![PendingFriendRequest {
                    req_id: "req-42".to_string(),
                    from_uid: "KC-9P4Q2W8".to_string(),
                    from_nick: "布偶".to_string(),
                    note: "加个好友喵".to_string(),
                }],
                friends: vec![VisitFriendSummary {
                    uid: "KC-9P4Q2W8".to_string(),
                    nick: "布偶".to_string(),
                    remark: Some("搭子".to_string()),
                    breed: Some("ragdoll".to_string()),
                    online: true,
                }],
                ..Default::default()
            },
            ..Default::default()
        };

        let encoded = serde_json::to_string(&snapshot).expect("serialize snapshot");
        let decoded: DaemonSnapshot = serde_json::from_str(&encoded).expect("deserialize snapshot");
        assert_eq!(decoded, snapshot);
        assert!(!decoded.is_saved_output_offline());

        let mut pinned_online = decoded.clone();
        pinned_online.settings.display_id = Some("DP-2".to_string());
        assert!(!pinned_online.is_saved_output_offline());

        let mut pinned_offline = pinned_online;
        pinned_offline.settings.display_id = Some("HDMI-A-1".to_string());
        assert!(pinned_offline.is_saved_output_offline());
        assert_eq!(
            pinned_offline.effective_compositor_awareness_backend(),
            CompositorAwarenessBackend::ForeignToplevel
        );
        assert!(!pinned_offline.niri_awareness_available());

        // Legacy snapshots setting only compositor_awareness_active=true resolve cleanly to NiriIpc
        let legacy: DaemonSnapshot =
            serde_json::from_str(r#"{"settings":{},"paused":false,"overlay_mode":"overlay_surface","grab_coordinate_mode":"unprobed","global_input_active":true,"compositor_awareness_active":true,"visit":{"my_uid":"","my_nick":"","connection":"offline","phase":"idle","online_count":0,"dock_mode":"beside","my_prop":"cushion","guest_prop":"cushion"}}"#)
                .expect("deserialize legacy snapshot");
        assert_eq!(
            legacy.effective_compositor_awareness_backend(),
            CompositorAwarenessBackend::NiriIpc
        );
        assert!(legacy.niri_awareness_available());
    }

    #[test]
    fn ipc_socket_fallback_scopes_tmp_path_by_effective_uid() {
        assert_eq!(
            resolve_ipc_socket_path(Some("/run/user/1000"), 1000),
            PathBuf::from("/run/user/1000/kurocat-wayland.sock")
        );
        assert_eq!(
            resolve_ipc_socket_path(None, 1000),
            PathBuf::from("/tmp/kurocat-wayland-1000.sock")
        );
        assert_eq!(
            resolve_ipc_socket_path(Some("   "), 1001),
            PathBuf::from("/tmp/kurocat-wayland-1001.sock")
        );
    }

    #[test]
    fn panel_tab_target_parses_cli_strings_and_round_trips_json() {
        for (raw, expected) in [
            ("settings", PanelTabTarget::Settings),
            ("  SETTINGS ", PanelTabTarget::Settings),
            ("wardrobe", PanelTabTarget::Wardrobe),
            ("Wardrobe", PanelTabTarget::Wardrobe),
            ("visit", PanelTabTarget::Visit),
            ("VISIT", PanelTabTarget::Visit),
        ] {
            assert_eq!(PanelTabTarget::from_arg_str(raw), Some(expected));
            assert_eq!(raw.parse::<PanelTabTarget>(), Ok(expected));
            let json = serde_json::to_string(&expected).expect("serialize tab");
            assert_eq!(json, format!("\"{}\"", expected.as_str()));
            let decoded: PanelTabTarget = serde_json::from_str(&json).expect("deserialize tab");
            assert_eq!(decoded, expected);
        }
        assert_eq!(PanelTabTarget::from_arg_str(""), None);
        assert_eq!(PanelTabTarget::from_arg_str("unknown"), None);
        assert!("unknown".parse::<PanelTabTarget>().is_err());
    }
}
