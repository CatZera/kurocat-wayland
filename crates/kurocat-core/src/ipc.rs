//! Shared IPC command and snapshot types exchanged between the resident daemon
//! (`kurocat-app` / `kurocat-wayland`) and the on-demand `Panel Process` (`kurocat-panel`)
//! over `$XDG_RUNTIME_DIR/kurocat-wayland.sock`.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::animation::PetExpression;
use crate::profile::ProfileSettings;
use crate::state::{CompanionProp, GuestDockMode};

/// Default Unix domain socket filename inside `$XDG_RUNTIME_DIR`.
pub const IPC_SOCKET_FILE_NAME: &str = "kurocat-wayland.sock";

/// Resolve the default Unix socket path for daemon <-> `Panel Process` IPC.
pub fn default_ipc_socket_path() -> PathBuf {
    if let Ok(runtime_dir) = std::env::var("XDG_RUNTIME_DIR") {
        let trimmed = runtime_dir.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join(IPC_SOCKET_FILE_NAME);
        }
    }
    PathBuf::from("/tmp").join(IPC_SOCKET_FILE_NAME)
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
    pub friends: Vec<VisitFriendSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
}

/// Full daemon state snapshot sent to the `Panel Process` on connect and state updates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DaemonSnapshot {
    pub settings: ProfileSettings,
    pub paused: bool,
    pub overlay_mode: OverlayMode,
    pub grab_coordinate_mode: GrabCoordinateMode,
    pub global_input_active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_notice: Option<String>,
    pub visit: VisitStatusSummary,
}

impl Default for DaemonSnapshot {
    fn default() -> Self {
        Self {
            settings: ProfileSettings::default(),
            paused: false,
            overlay_mode: OverlayMode::OverlaySurface,
            grab_coordinate_mode: GrabCoordinateMode::Unprobed,
            global_input_active: false,
            status_notice: None,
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
    SetExpression {
        expression: PetExpression,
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
    VisitRemoveFriend {
        uid: String,
    },
    VisitRefreshFriends,
    QuitDaemon,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_commands_and_daemon_snapshot_round_trip_as_json() {
        let commands = vec![
            PanelCommand::GetSnapshot,
            PanelCommand::SetBreed {
                breed: "ragdoll".to_string(),
            },
            PanelCommand::SetScale { scale: 1.4 },
            PanelCommand::SetVisitGuestShowTyping { enabled: false },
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
            PanelCommand::UpdateSettings {
                settings: Box::new(ProfileSettings::default()),
            },
        ];

        for cmd in commands {
            let line = serde_json::to_string(&cmd).expect("serialize command");
            let decoded: PanelCommand = serde_json::from_str(&line).expect("deserialize command");
            assert_eq!(decoded, cmd);
        }

        let snapshot = DaemonSnapshot {
            overlay_mode: OverlayMode::GracefulFallback,
            grab_coordinate_mode: GrabCoordinateMode::CompositorToplevelMove,
            status_notice: Some("Running in xdg_toplevel Graceful Fallback".to_string()),
            visit: VisitStatusSummary {
                my_uid: "KC-7K9M3P2".to_string(),
                my_nick: "小黑".to_string(),
                connection: VisitConnectionState::Online,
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
    }
}
