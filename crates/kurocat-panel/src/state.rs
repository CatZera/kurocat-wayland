//! Pure, headless state and reducer (`PanelModel::update`) for the `--panel` `Panel Process`.
//!
//! Decouples all state transitions, clamping, `>= 4px` resize persistence thresholding,
//! `menuPinned` focus-loss behavior, status banner synthesis, UID validation, and IPC
//! command generation from `iced` windowing so every behavior is unit-tested headless.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use kurocat_core::animation::PetExpression;
use kurocat_core::breeds::{all_breeds, canonical_breed_id, CollarColor};
use kurocat_core::ipc::{
    CompositorAwarenessBackend, DaemonSnapshot, OverlayMode, PanelCommand, PanelTabTarget,
    VisitConnectionState, VisitSessionPhase,
};
use kurocat_core::profile::{
    normalize_display_id, normalize_menu_height, normalize_menu_width, normalize_opacity,
    normalize_scale, normalize_sound_volume, normalize_visit_uid, parse_niri_hide_app_ids,
    KeyboardOrientation, RenderMode, TailKeyMode, MENU_HEIGHT_MAX, MENU_HEIGHT_MIN, MENU_WIDTH_MAX,
    MENU_WIDTH_MIN,
};
use kurocat_core::state::{CompanionProp, GuestDockMode};
use kurocat_core::wardrobe::{
    clamp_wardrobe_offset, clamp_wardrobe_scale, has_glb_extension, has_sticker_extension,
    normalize_hex_color, normalize_local_asset_path, WardrobeSlot, WardrobeTransform,
};

use crate::ipc::{DoorPolicy, PanelToDaemon};
use crate::scroll_opt::sanitize_scale_factor;

/// Grace window (`350ms`) after slider release during which in-flight pre-release daemon
/// snapshots still queued in the Unix socket pipe cannot roll the committed slider value back.
const POST_RELEASE_COMMIT_GRACE: Duration = Duration::from_millis(350);

/// Maximum number of lagging pre-release snapshots skipped after slider release before yielding.
const POST_RELEASE_MAX_STALE_SKIPS: u8 = 16;

/// Default logical width when `ProfileSettings.menu_width` has not been customized yet.
pub const DEFAULT_PANEL_WIDTH: f64 = 410.0;

/// Default logical height when `ProfileSettings.menu_height` has not been customized yet.
pub const DEFAULT_PANEL_HEIGHT: f64 = 640.0;

/// Minimum delta in logical pixels required before persisting a window resize over IPC.
pub const RESIZE_PERSIST_THRESHOLD_PX: f64 = 4.0;

/// Breakpoint below which UI rows switch to compact vertical/wrapped layout (`260..360` px).
pub const COMPACT_LAYOUT_WIDTH_PX: f64 = 360.0;

/// Maximum Unicode scalar count accepted from the quick chat box in one submission.
pub const MAX_CHAT_INPUT_CHARS: usize = 64;

/// Maximum Unicode scalar count accepted for an outbound UID friend request note.
pub const MAX_FRIEND_NOTE_CHARS: usize = 24;

/// Maximum Unicode scalar count accepted for the user's Visit nickname (`visitNick`).
pub const MAX_VISIT_NICK_CHARS: usize = 16;

/// All 7 selectable guest dock modes shown in the Visit tab (`beside`, `free`, `stack`,
/// `stack-host-top`, `co-type`, `edge-left`, `edge-right`).
pub const PANEL_DOCK_MODES: [GuestDockMode; 7] = GuestDockMode::ALL;

/// Selectable companion props shown in the Visit tab (`pure`, `cushion`, `keyboard`, `book`, `cafe`, `scratcher`).
pub const PANEL_COMPANION_PROPS: [CompanionProp; 6] = CompanionProp::ALL;

/// Selectable quick facial expressions shown in the Settings tab.
pub const PANEL_EXPRESSIONS: [PetExpression; 8] = PetExpression::ALL;

/// Selectable desk keyboard orientations shown in the Settings tab (`cat`, `viewer`).
pub const PANEL_KEYBOARD_ORIENTATIONS: [KeyboardOrientation; 2] = KeyboardOrientation::ALL;

/// Selectable renderer modes shown in the Settings tab (`"2d"` CPU, `"3d"` EGL/GLES 3.0).
pub const PANEL_RENDER_MODES: [RenderMode; 2] = RenderMode::ALL;

/// Selectable 3rd-hand tail-key participation modes shown in the Settings tab (`smart`, `edge`, `off`).
pub const PANEL_TAIL_KEY_MODES: [TailKeyMode; 3] = TailKeyMode::PANEL_MODES;

/// Selectable 3D **Wardrobe Loadout** slots shown in the Wardrobe tab (`headTop`, `face`, `neck`).
pub const PANEL_WARDROBE_SLOTS: [WardrobeSlot; 3] = WardrobeSlot::ALL;

/// Clamp raw logical `(width, height)` into `260..=720` x `360..=1100`.
pub fn clamp_panel_size(width: f64, height: f64) -> (f64, f64) {
    let w = if width.is_finite() {
        width.clamp(MENU_WIDTH_MIN, MENU_WIDTH_MAX)
    } else {
        DEFAULT_PANEL_WIDTH
    };
    let h = if height.is_finite() {
        height.clamp(MENU_HEIGHT_MIN, MENU_HEIGHT_MAX)
    } else {
        DEFAULT_PANEL_HEIGHT
    };
    (w, h)
}

/// Resolve initial logical `(width, height)` from `DaemonSnapshot` settings, clamped to valid bounds.
pub fn initial_panel_size(snapshot: &DaemonSnapshot) -> (f64, f64) {
    let w = normalize_menu_width(snapshot.settings.menu_width).unwrap_or(DEFAULT_PANEL_WIDTH);
    let h = normalize_menu_height(snapshot.settings.menu_height).unwrap_or(DEFAULT_PANEL_HEIGHT);
    clamp_panel_size(w, h)
}

/// Normalize and validate a user-entered friend UID string via unified `kurocat-core` rules.
#[inline]
pub fn normalize_friend_uid_input(raw: &str) -> Option<String> {
    normalize_visit_uid(raw)
}

/// Format an output scale factor compactly for UI labels (e.g. `1.0` -> `"1x"`, `1.5` -> `"1.5x"`, `2.6667` -> `"2.67x"`).
pub fn format_output_scale(scale: f64) -> String {
    if !scale.is_finite() || scale <= 0.0 {
        return "1x".to_string();
    }
    let rounded2 = (scale * 100.0).round() / 100.0;
    if (rounded2 - rounded2.round()).abs() < 0.005 {
        format!("{:.0}x", rounded2.round())
    } else if ((rounded2 * 10.0) - (rounded2 * 10.0).round()).abs() < 0.005 {
        format!("{:.1}x", rounded2)
    } else {
        format!("{:.2}x", rounded2)
    }
}

/// Monitor selector option projected from [`DaemonSnapshot`] for `Output Affinity` selection.
#[derive(Debug, Clone, PartialEq)]
pub struct MonitorOption {
    /// Target `displayId` (`None` for `Auto (Follow Focused)`, `Some(name)` for a connector).
    pub display_id: Option<String>,
    /// Optional monitor description / make & model.
    pub description: Option<String>,
    /// Whether this option matches the user's persisted `ProfileSettings::display_id`.
    pub selected: bool,
    /// `true` when this represents a saved `displayId` that is currently disconnected.
    pub offline: bool,
    /// Logical `(width, height)` when connected.
    pub logical_size: Option<(u32, u32)>,
    /// Effective scale factor when connected.
    pub scale: Option<f64>,
}

/// Top-level utility panel tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PanelTab {
    #[default]
    Settings,
    Wardrobe,
    Visit,
}

impl PanelTab {
    pub const ALL: [Self; 3] = [Self::Settings, Self::Wardrobe, Self::Visit];
}

impl From<PanelTabTarget> for PanelTab {
    fn from(target: PanelTabTarget) -> Self {
        match target {
            PanelTabTarget::Settings => Self::Settings,
            PanelTabTarget::Wardrobe => Self::Wardrobe,
            PanelTabTarget::Visit => Self::Visit,
        }
    }
}

impl From<PanelTab> for PanelTabTarget {
    fn from(tab: PanelTab) -> Self {
        match tab {
            PanelTab::Settings => Self::Settings,
            PanelTab::Wardrobe => Self::Wardrobe,
            PanelTab::Visit => Self::Visit,
        }
    }
}

/// Active color scheme of the `Panel Process` UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PanelThemeMode {
    #[default]
    Dark,
    Light,
}

impl PanelThemeMode {
    /// Detect initial light/dark mode from environment hints, defaulting to `Dark`.
    pub fn detect_from_env() -> Self {
        if let Ok(explicit) = std::env::var("KUROCAT_PANEL_THEME") {
            if explicit.trim().eq_ignore_ascii_case("light") {
                return Self::Light;
            }
            if explicit.trim().eq_ignore_ascii_case("dark") {
                return Self::Dark;
            }
        }
        if let Ok(gtk_theme) = std::env::var("GTK_THEME") {
            let lower = gtk_theme.to_ascii_lowercase();
            if lower.contains("dark") {
                return Self::Dark;
            }
            if lower.contains("light") {
                return Self::Light;
            }
        }
        if let Ok(colorfgbg) = std::env::var("COLORFGBG") {
            if let Some(bg_part) = colorfgbg.rsplit(';').next() {
                if let Ok(bg_code) = bg_part.trim().parse::<u8>() {
                    if bg_code >= 7 && bg_code != 8 {
                        return Self::Light;
                    }
                }
            }
        }
        Self::Dark
    }

    /// Flip between `Dark` and `Light`.
    pub const fn toggled(self) -> Self {
        match self {
            Self::Dark => Self::Light,
            Self::Light => Self::Dark,
        }
    }
}

/// Visual severity of a status banner rendered at the top of the Settings tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BannerTone {
    Info,
    Warning,
    Error,
}

/// Semantic category of a Settings status banner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusBannerKind {
    DaemonDisconnected,
    GracefulFallback,
    RenderFallback,
    EvdevInputHint,
    DaemonNotice,
}

/// Actionable diagnostic banner surfaced in the Settings tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusBanner {
    pub kind: StatusBannerKind,
    pub tone: BannerTone,
    pub title: String,
    pub detail: String,
}

/// Pure generalized `Compositor Awareness` UI status projected from [`DaemonSnapshot`]
/// across `NiriIpc`, `ForeignToplevel` (Hyprland/Sway/River/LabWC), and standard `None`
/// (KDE Plasma 6 `Layer::Top` yield / GNOME `Graceful Fallback`) modes (ADR 0012).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompositorAwarenessUiStatus {
    pub backend: CompositorAwarenessBackend,
    pub heading: String,
    pub status_badge: String,
    pub show_niri_overview_toggle: bool,
    pub show_niri_only_overview_note: bool,
    pub app_id_editor_enabled: bool,
    pub capability_summary: String,
}

/// Identifies which continuous slider the user is actively dragging so lagging inbound
/// [`DaemonSnapshot`] echoes never jump the thumb backwards mid-drag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveSliderDrag {
    Scale,
    Opacity,
    SoundVolume,
    WardrobeTransform(WardrobeSlot),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum PendingSliderValue {
    Scale(f64),
    Opacity(f64),
    SoundVolume(f64),
    WardrobeTransform {
        slot: WardrobeSlot,
        transform: WardrobeTransform,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct PendingSliderCommit {
    target: PendingSliderValue,
    released_at: Instant,
    remaining_skips: u8,
}

/// Pure side-effect description returned by [`PanelModel::update`].
#[derive(Debug, Clone, PartialEq)]
pub enum PanelEffect {
    /// Transmit a [`PanelToDaemon`] message over the Unix domain socket.
    SendIpc(PanelToDaemon),
    /// Write text (e.g. own Visit UID) to the Wayland system clipboard.
    CopyToClipboard(String),
    /// Close the window and exit the `--panel` child process cleanly.
    ExitPanel,
}

/// UI, window, and IPC messages processed by [`PanelModel::update`].
#[derive(Debug, Clone, PartialEq)]
pub enum PanelMessage {
    // Header controls
    SelectTab(PanelTab),
    TogglePinned,
    SetPinned(bool),
    ToggleTheme,

    // Settings tab controls
    SelectOutputAffinity(Option<String>),
    ToggleHideOnNiriOverview(bool),
    NiriHideAppIdsInputChanged(String),
    SubmitNiriHideAppIds,
    SelectBreed(String),
    ScaleChanged(f32),
    ScaleReleased,
    OpacityChanged(f32),
    OpacityReleased,
    ToggleAlwaysOnTop(bool),
    ToggleYieldOnFullscreen(bool),
    ToggleClickThroughLocked(bool),
    ToggleHoverFadeMode(bool),
    ToggleAutostart(bool),
    ToggleWhiteKeyboard(bool),
    ToggleTrackpadEnabled(bool),
    TogglePureDeskMode(bool),
    ToggleShowKeyBubbles(bool),
    SelectRenderMode(RenderMode),
    TogglePlushFur3d(bool),
    SelectKeyboardOrientation(KeyboardOrientation),
    SelectTailKeyMode(TailKeyMode),
    SelectCollarColor(CollarColor),
    CatNameTagInputChanged(String),
    SubmitCatNameTag,
    ToggleSoundEnabled(bool),
    ToggleTypingSound(bool),
    ToggleIdlePurr(bool),
    ToggleSoundMuted(bool),
    SoundVolumeChanged(f32),
    SoundVolumeReleased,
    SelectExpression(PetExpression),
    ToggleExpressionHotkeys(bool),
    PauseHotkeyInputChanged(String),
    SubmitPauseHotkey,
    ToggleGuestTypingFeedback(bool),
    TogglePaused(bool),
    ResetPosition,

    // Wardrobe tab controls
    SelectWardrobeSlot(WardrobeSlot),
    EquipWardrobeAccessory {
        slot: WardrobeSlot,
        item_id: Option<String>,
    },
    ToggleWardrobeHeadset(bool),
    SelectWardrobeColor {
        slot: WardrobeSlot,
        color: String,
        accent: Option<String>,
    },
    WardrobeOffsetXChanged(f32),
    WardrobeOffsetYChanged(f32),
    WardrobeScaleChanged(f32),
    WardrobeTransformReleased,
    ResetWardrobeSlot(WardrobeSlot),
    WardrobeGlbPathInputChanged(String),
    SubmitWardrobeGlbImport,
    RemoveWardrobeImportedAccessory(String),

    // Visit tab controls
    ToggleVisitConnection,
    CopyOwnUid,
    VisitNickInputChanged(String),
    SubmitVisitNick,
    SelectDoorPolicy(DoorPolicy),
    FriendUidInputChanged(String),
    FriendNoteInputChanged(String),
    SubmitAddFriend,
    ReplyFriendRequest {
        req_id: String,
        from_uid: String,
        accept: bool,
    },
    KnockFriend(String),
    CancelOutgoingKnock,
    ReplyIncomingKnock(bool),
    RemoveFriend(String),
    RefreshFriends,
    SelectDockMode(GuestDockMode),
    SelectCompanionProp(CompanionProp),
    LeaveVisit,
    ChatInputChanged(String),
    SubmitChat,
    OpenInlineChat {
        guest: bool,
    },

    // Window lifecycle events
    WindowOpened {
        width: f32,
        height: f32,
    },
    WindowResized {
        width: f32,
        height: f32,
    },
    WindowRescaled(f32),
    WindowFocused,
    WindowUnfocused,
    WindowCloseRequested,
    WindowFileHovered(PathBuf),
    WindowFileDropped(PathBuf),
    WindowFilesHoveredLeft,

    // IPC events from daemon
    IpcSnapshotReceived(Box<DaemonSnapshot>),
    IpcFocusTabReceived(PanelTabTarget),
    IpcCloseRequested,
    IpcDisconnected,
}

/// Pure state container for the `--panel` `Panel Process`.
#[derive(Debug, Clone, PartialEq)]
pub struct PanelModel {
    pub active_tab: PanelTab,
    pub active_wardrobe_slot: WardrobeSlot,
    pub theme_mode: PanelThemeMode,
    pub snapshot: DaemonSnapshot,
    pub door_policy: DoorPolicy,
    pub daemon_connected: bool,
    pub live_window_size: (f64, f64),
    pub last_persisted_size: (f64, f64),
    pub has_focused: bool,
    pub uid_copied_feedback: bool,
    pub cat_name_tag_input: String,
    pub pause_hotkey_input: String,
    pub niri_hide_app_ids_input: String,
    pub visit_nick_input: String,
    pub add_friend_uid_input: String,
    pub add_friend_note_input: String,
    pub add_friend_error: Option<String>,
    pub chat_input: String,
    pub wardrobe_glb_path_input: String,
    pub wardrobe_glb_error: Option<String>,
    pub wardrobe_file_hovered: bool,
    pub active_slider_drag: Option<ActiveSliderDrag>,
    pending_slider_commit: Option<PendingSliderCommit>,
    pub window_scale_factor: Option<f32>,
}

impl Default for PanelModel {
    fn default() -> Self {
        Self::from_snapshot(DaemonSnapshot::default())
    }
}

impl PanelModel {
    /// Initialize a `PanelModel` from a [`DaemonSnapshot`] (focused=true by default for headless tests).
    pub fn from_snapshot(mut snapshot: DaemonSnapshot) -> Self {
        snapshot.settings.normalize();
        snapshot.wardrobe.normalize();
        let size = initial_panel_size(&snapshot);
        let door_policy = DoorPolicy::from_settings(&snapshot.settings);
        let cat_name_tag_input = snapshot
            .settings
            .cat_name_tag_name(&snapshot.settings.cat_breed);
        let pause_hotkey_input = snapshot.settings.pause_hotkey.clone();
        let niri_hide_app_ids_input = snapshot.settings.niri_hide_app_ids().join(", ");
        let visit_nick_input = snapshot.visit.my_nick.clone();
        Self {
            active_tab: PanelTab::Settings,
            active_wardrobe_slot: WardrobeSlot::HeadTop,
            theme_mode: PanelThemeMode::Dark,
            snapshot,
            door_policy,
            daemon_connected: true,
            live_window_size: size,
            last_persisted_size: size,
            has_focused: true,
            uid_copied_feedback: false,
            cat_name_tag_input,
            pause_hotkey_input,
            niri_hide_app_ids_input,
            visit_nick_input,
            add_friend_uid_input: String::new(),
            add_friend_note_input: String::new(),
            add_friend_error: None,
            chat_input: String::new(),
            wardrobe_glb_path_input: String::new(),
            wardrobe_glb_error: None,
            wardrobe_file_hovered: false,
            active_slider_drag: None,
            pending_slider_commit: None,
            window_scale_factor: None,
        }
    }

    /// Configure initial window state for a newly spawned Wayland window (`has_focused = false`
    /// until the compositor delivers the first `WindowFocused` event).
    pub fn with_runtime_launch_defaults(mut self, theme_mode: PanelThemeMode) -> Self {
        self.theme_mode = theme_mode;
        self.has_focused = false;
        self
    }

    /// Deep-link initial startup tab (`--panel --tab <settings|wardrobe|visit>`).
    pub fn with_initial_tab(mut self, initial_tab: Option<PanelTabTarget>) -> Self {
        if let Some(target) = initial_tab {
            self.active_tab = PanelTab::from(target);
        }
        self
    }

    /// Returns `true` when `menuPinned` is active (suppressing blur auto-hide).
    pub fn is_pinned(&self) -> bool {
        self.snapshot.settings.menu_pinned
    }

    /// Returns `true` when the live window width is narrow (`< 360` logical px).
    pub fn is_compact_width(&self) -> bool {
        self.live_window_size.0 < COMPACT_LAYOUT_WIDTH_PX
    }

    /// Resolve the active Wayland HiDPI scale factor (`>= 1.0`) for scroll pixel normalization,
    /// preferring the live `iced` window scale factor (`WindowRescaled` / `window::scale_factor`)
    /// and falling back to `DaemonSnapshot`'s active `ConnectedOutput::scale` (or `1.0`).
    pub fn effective_scale_factor(&self) -> f32 {
        if let Some(live_sf) = self.window_scale_factor {
            if live_sf.is_finite() && live_sf >= 1.0 {
                return live_sf;
            }
        }

        let matched_output = self
            .snapshot
            .active_output
            .as_deref()
            .and_then(|active| {
                self.snapshot
                    .connected_outputs
                    .iter()
                    .find(|o| o.name == active)
            })
            .or_else(|| {
                normalize_display_id(self.snapshot.settings.display_id.as_deref()).and_then(
                    |saved| {
                        self.snapshot
                            .connected_outputs
                            .iter()
                            .find(|o| o.name == saved)
                    },
                )
            })
            .or_else(|| self.snapshot.connected_outputs.first());

        matched_output
            .map(|out| sanitize_scale_factor(out.scale as f32))
            .unwrap_or(1.0)
    }

    fn arm_pending_slider_commit(&mut self, drag: ActiveSliderDrag) {
        let target = match drag {
            ActiveSliderDrag::Scale => PendingSliderValue::Scale(self.snapshot.settings.scale),
            ActiveSliderDrag::Opacity => {
                PendingSliderValue::Opacity(self.snapshot.settings.opacity)
            }
            ActiveSliderDrag::SoundVolume => {
                PendingSliderValue::SoundVolume(self.snapshot.settings.sound_volume)
            }
            ActiveSliderDrag::WardrobeTransform(slot) => PendingSliderValue::WardrobeTransform {
                slot,
                transform: self.snapshot.wardrobe.slot_transform(slot),
            },
        };
        self.pending_slider_commit = Some(PendingSliderCommit {
            target,
            released_at: Instant::now(),
            remaining_skips: POST_RELEASE_MAX_STALE_SKIPS,
        });
    }

    /// Canonical active breed ID resolved against `kurocat_core::breeds`.
    pub fn active_breed_id(&self) -> &'static str {
        canonical_breed_id(&self.snapshot.settings.cat_breed)
    }

    /// Effective runtime `Compositor Awareness` backend (`NiriIpc`, `ForeignToplevel`, or `None`).
    pub fn compositor_awareness_backend(&self) -> CompositorAwarenessBackend {
        self.snapshot.effective_compositor_awareness_backend()
    }

    /// Returns `true` when 0-FPS `Compositor Awareness` (`NiriIpc` or `ForeignToplevel`) is active.
    pub fn is_compositor_awareness_active(&self) -> bool {
        self.compositor_awareness_backend().is_active()
    }

    /// Project generalized `Compositor Awareness` section title, status badge, toggle availability,
    /// and capability summary for the Settings tab (`NiriIpc` / `ForeignToplevel` / `None`).
    pub fn compositor_awareness_ui_status(&self, compact: bool) -> CompositorAwarenessUiStatus {
        let backend = self.compositor_awareness_backend();
        let heading = if compact {
            "合成器自动避让".to_string()
        } else {
            "合成器自动避让 · Compositor Awareness".to_string()
        };

        let (
            status_badge,
            show_niri_overview_toggle,
            show_niri_only_overview_note,
            app_id_editor_enabled,
            capability_summary,
        ) = match backend {
            CompositorAwarenessBackend::NiriIpc => (
                if compact {
                    "Niri · 0 FPS".to_string()
                } else {
                    "Niri IPC · 0 FPS 避让".to_string()
                },
                true,
                false,
                true,
                "Niri ($NIRI_SOCKET) 已连接：当当前屏幕全屏 (需开启全屏避让)、Niri 概览 (Overview) 打开或工作区窗口匹配上述 app_id 时自动 0 FPS 隐藏，结束后原位恢复 · Niri active: Fullscreen + Overview + app_id 0-FPS hide.".to_string(),
            ),
            CompositorAwarenessBackend::ForeignToplevel => (
                if compact {
                    "Foreign-Toplevel · 0 FPS".to_string()
                } else {
                    "Foreign-Toplevel · 0 FPS 避让".to_string()
                },
                false,
                true,
                true,
                "Wayland Foreign-Toplevel 已激活 (Hyprland / Sway / River / LabWC)：当当前屏幕存在非最小化全屏窗口 (需开启全屏避让) 或当前焦点窗口 (activated) 匹配上述 app_id 时自动 0 FPS 隐藏，结束后原位恢复 · Foreign-Toplevel active: per-output Fullscreen + focused app_id 0-FPS hide.".to_string(),
            ),
            CompositorAwarenessBackend::None => {
                if self.snapshot.overlay_mode == OverlayMode::GracefulFallback {
                    (
                        if compact {
                            "兼容窗口 Fallback".to_string()
                        } else {
                            "兼容模式 · Graceful Fallback".to_string()
                        },
                        false,
                        false,
                        false,
                        "当前为兼容顶层窗口模式 (Graceful Fallback，如 GNOME Wayland)：窗口层级由合成器管理；按 app_id 0 FPS 自动隐藏需 Niri 或支持 zwlr_foreign_toplevel_management_v1 的合成器（已保存的 niriHideAppIds 配置会无损保留） · Graceful Fallback mode (app_id auto-hide requires Niri or wlr-foreign-toplevel; saved niriHideAppIds preserved losslessly).".to_string(),
                    )
                } else {
                    (
                        if compact {
                            "Layer::Top 标准".to_string()
                        } else {
                            "标准模式 · Layer::Top Yield".to_string()
                        },
                        false,
                        false,
                        false,
                        "当前为标准 wlr-layer-shell 模式 (如 KDE Plasma 6)：开启「全屏避让」即可通过 Layer::Top 自动让位于全屏应用；按 app_id 0 FPS 自动隐藏需 Niri 或支持 zwlr_foreign_toplevel_management_v1 的合成器（已保存的 niriHideAppIds 配置会无损保留） · Standard wlr-layer-shell Layer::Top fullscreen yield (app_id auto-hide requires Niri or wlr-foreign-toplevel; saved niriHideAppIds preserved losslessly).".to_string(),
                    )
                }
            }
        };

        CompositorAwarenessUiStatus {
            backend,
            heading,
            status_badge,
            show_niri_overview_toggle,
            show_niri_only_overview_note,
            app_id_editor_enabled,
            capability_summary,
        }
    }

    /// Returns `true` when an active Visit session with a guest/host peer is underway.
    pub fn has_active_visit(&self) -> bool {
        self.snapshot.visit.phase == VisitSessionPhase::Visiting
            || self.snapshot.visit.active_guest_uid.is_some()
    }

    /// Returns `true` when the pet is currently rendering in 2D mode (either by preference or
    /// due to EGL 3D fallback), so the Wardrobe tab displays the informational note clarifying
    /// that all 12 built-in accessories + `headset` render in both 2D & 3D while custom `.glb`
    /// models require 3D mode.
    pub fn should_show_wardrobe_2d_notice(&self) -> bool {
        self.snapshot.active_render_mode == RenderMode::TwoD
            || self.snapshot.settings.render_mode_enum() == RenderMode::TwoD
    }

    /// Project the live `Output Affinity` monitor selector choices (`Auto` + connected outputs
    /// + saved offline `displayId` if currently disconnected).
    pub fn monitor_options(&self) -> Vec<MonitorOption> {
        let saved = normalize_display_id(self.snapshot.settings.display_id.as_deref());
        let mut options = Vec::with_capacity(self.snapshot.connected_outputs.len() + 2);
        options.push(MonitorOption {
            display_id: None,
            description: None,
            selected: saved.is_none(),
            offline: false,
            logical_size: None,
            scale: None,
        });

        for out in &self.snapshot.connected_outputs {
            options.push(MonitorOption {
                display_id: Some(out.name.clone()),
                description: out.description.clone(),
                selected: saved.as_deref() == Some(out.name.as_str()),
                offline: false,
                logical_size: Some((out.logical_width, out.logical_height)),
                scale: Some(out.scale),
            });
        }

        if let Some(saved_name) = saved {
            if !self
                .snapshot
                .connected_outputs
                .iter()
                .any(|out| out.name == saved_name)
            {
                options.push(MonitorOption {
                    display_id: Some(saved_name),
                    description: None,
                    selected: true,
                    offline: true,
                    logical_size: None,
                    scale: None,
                });
            }
        }

        options
    }

    /// Warning text displayed inside the Monitor card when the user's saved `displayId` is offline.
    pub fn offline_output_notice(&self) -> Option<String> {
        if !self.snapshot.is_saved_output_offline() {
            return None;
        }
        let saved = normalize_display_id(self.snapshot.settings.display_id.as_deref())?;
        if let Some(active) = self
            .snapshot
            .active_output
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(format!(
                "已绑定的显示器 {saved} 当前未连接，正临时显示在 {active}；重新接入后将自动迁回 · Saved output {saved} is offline (temporarily on {active}); will return on reconnect."
            ))
        } else {
            Some(format!(
                "已绑定的显示器 {saved} 当前未连接；重新接入后将自动迁回 · Saved output {saved} is offline; will return automatically on reconnect."
            ))
        }
    }

    /// Build status banners for the Settings tab (**Graceful Fallback**, `evdev` permission denied,
    /// daemon disconnect, and custom daemon status notices).
    pub fn settings_status_banners(&self) -> Vec<StatusBanner> {
        let mut banners = Vec::new();

        if !self.daemon_connected {
            banners.push(StatusBanner {
                kind: StatusBannerKind::DaemonDisconnected,
                tone: BannerTone::Error,
                title: "守护进程已断开 · Daemon Disconnected".to_string(),
                detail: "与 kurocat-wayland 后台进程的连接已关闭，设置变更将无法保存。请重新启动主程序。".to_string(),
            });
        }

        if self.snapshot.overlay_mode == OverlayMode::GracefulFallback {
            banners.push(StatusBanner {
                kind: StatusBannerKind::GracefulFallback,
                tone: BannerTone::Info,
                title: "兼容顶层窗口模式 · Graceful Fallback (xdg_toplevel)".to_string(),
                detail: "当前合成器未提供 zwlr_layer_shell_v1（如 GNOME Wayland），已自动切换至无边框透明 xdg_toplevel 窗口并启用原生窗口拖拽。".to_string(),
            });
        }

        if let Some(fallback) = self
            .snapshot
            .render_fallback_notice
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            banners.push(StatusBanner {
                kind: StatusBannerKind::RenderFallback,
                tone: BannerTone::Warning,
                title: "3D 渲染已自动回退至 2D · 3D Renderer Fallback to 2D".to_string(),
                detail: fallback.to_string(),
            });
        }

        let notice_text = self
            .snapshot
            .status_notice
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let notice_mentions_evdev = notice_text.is_some_and(|n| {
            let lower = n.to_ascii_lowercase();
            lower.contains("evdev")
                || lower.contains("permission denied")
                || lower.contains("/dev/input")
                || lower.contains("input group")
        });

        let notice_duplicates_fallback = notice_text.is_some_and(|n| {
            let lower = n.to_ascii_lowercase();
            self.snapshot.overlay_mode == OverlayMode::GracefulFallback
                && (lower.contains("graceful fallback") || lower.contains("xdg_toplevel"))
        });

        if !self.snapshot.global_input_active || notice_mentions_evdev {
            let detail = match notice_text {
                Some(n) if notice_mentions_evdev => n.to_string(),
                _ => "未启用全局键鼠监听 (/dev/input/event* 权限不足或无可用设备)。可执行 `sudo usermod -aG input $USER` 后重新登录，或运行 `sudo setfacl -m u:$USER:r /dev/input/event*` 授权只读访问。".to_string(),
            };
            banners.push(StatusBanner {
                kind: StatusBannerKind::EvdevInputHint,
                tone: BannerTone::Warning,
                title: "全局按键捕获受限 · Global Input (evdev) Inactive".to_string(),
                detail,
            });
        }

        if let Some(n) = notice_text {
            if !notice_mentions_evdev && !notice_duplicates_fallback {
                banners.push(StatusBanner {
                    kind: StatusBannerKind::DaemonNotice,
                    tone: BannerTone::Info,
                    title: "运行状态提示 · Runtime Notice".to_string(),
                    detail: n.to_string(),
                });
            }
        }

        banners
    }

    fn emit_ipc(&self, effects: &mut Vec<PanelEffect>, msg: PanelToDaemon) {
        if self.daemon_connected {
            effects.push(PanelEffect::SendIpc(msg));
        }
    }

    fn emit_settings_update(&self, effects: &mut Vec<PanelEffect>) {
        self.emit_ipc(
            effects,
            PanelToDaemon::Command(PanelCommand::UpdateSettings {
                settings: Box::new(self.snapshot.settings.clone()),
            }),
        );
    }

    fn emit_sound_update(&self, effects: &mut Vec<PanelEffect>) {
        let s = &self.snapshot.settings;
        self.emit_ipc(
            effects,
            PanelToDaemon::Command(PanelCommand::SetSoundConfig {
                sound_enabled: s.sound_enabled,
                typing_sound_enabled: s.typing_sound_enabled,
                idle_purr_enabled: s.idle_purr_enabled,
                sound_muted: s.sound_muted,
                sound_volume: s.sound_volume,
            }),
        );
    }

    /// Pure state transition function returning declarative [`PanelEffect`]s.
    pub fn update(&mut self, message: PanelMessage) -> Vec<PanelEffect> {
        let mut effects = Vec::new();

        match message {
            PanelMessage::SelectTab(tab) => {
                self.active_slider_drag = None;
                self.pending_slider_commit = None;
                self.active_tab = tab;
                self.uid_copied_feedback = false;
            }

            PanelMessage::TogglePinned => {
                let next = !self.snapshot.settings.menu_pinned;
                return self.update(PanelMessage::SetPinned(next));
            }

            PanelMessage::SetPinned(pinned) => {
                if self.snapshot.settings.menu_pinned != pinned {
                    self.snapshot.settings.menu_pinned = pinned;
                    self.emit_ipc(&mut effects, PanelToDaemon::SetPinned(pinned));
                }
            }

            PanelMessage::ToggleTheme => {
                self.theme_mode = self.theme_mode.toggled();
            }

            PanelMessage::SelectOutputAffinity(display_id) => {
                let normalized = normalize_display_id(display_id.as_deref());
                if self.snapshot.settings.display_id != normalized {
                    self.snapshot.settings.display_id = normalized.clone();
                    self.emit_ipc(
                        &mut effects,
                        PanelToDaemon::Command(PanelCommand::SetOutputAffinity {
                            display_id: normalized,
                        }),
                    );
                }
            }

            PanelMessage::ToggleHideOnNiriOverview(enabled) => {
                if self.snapshot.settings.hide_on_niri_overview() != enabled {
                    let hide_app_ids = self.snapshot.settings.niri_hide_app_ids();
                    self.snapshot.settings.set_hide_on_niri_overview(enabled);
                    self.emit_ipc(
                        &mut effects,
                        PanelToDaemon::Command(PanelCommand::SetNiriAwarenessConfig {
                            hide_on_overview: enabled,
                            hide_app_ids,
                        }),
                    );
                }
            }

            PanelMessage::NiriHideAppIdsInputChanged(value) => {
                self.niri_hide_app_ids_input = value;
            }

            PanelMessage::SubmitNiriHideAppIds => {
                let parsed = parse_niri_hide_app_ids(&self.niri_hide_app_ids_input);
                self.niri_hide_app_ids_input = parsed.join(", ");
                if self.snapshot.settings.niri_hide_app_ids() != parsed {
                    let hide_on_overview = self.snapshot.settings.hide_on_niri_overview();
                    self.snapshot.settings.set_niri_hide_app_ids(parsed.clone());
                    self.emit_ipc(
                        &mut effects,
                        PanelToDaemon::Command(PanelCommand::SetNiriAwarenessConfig {
                            hide_on_overview,
                            hide_app_ids: parsed,
                        }),
                    );
                }
            }

            PanelMessage::SelectBreed(breed_id) => {
                let canonical = if all_breeds().iter().any(|b| b.id == breed_id.trim()) {
                    breed_id.trim().to_string()
                } else {
                    canonical_breed_id(&breed_id).to_string()
                };
                if self.snapshot.settings.cat_breed != canonical {
                    self.snapshot.settings.cat_breed = canonical.clone();
                    self.cat_name_tag_input = self.snapshot.settings.cat_name_tag_name(&canonical);
                    self.emit_ipc(
                        &mut effects,
                        PanelToDaemon::Command(PanelCommand::SetBreed { breed: canonical }),
                    );
                }
            }

            PanelMessage::ScaleChanged(raw_scale) => {
                self.active_slider_drag = Some(ActiveSliderDrag::Scale);
                self.pending_slider_commit = None;
                let clamped = normalize_scale((f64::from(raw_scale) * 100.0).round() / 100.0);
                if (self.snapshot.settings.scale - clamped).abs() >= 0.005 {
                    self.snapshot.settings.scale = clamped;
                    self.emit_ipc(
                        &mut effects,
                        PanelToDaemon::Command(PanelCommand::SetScale { scale: clamped }),
                    );
                }
            }

            PanelMessage::ScaleReleased => {
                let prev = self
                    .active_slider_drag
                    .take()
                    .unwrap_or(ActiveSliderDrag::Scale);
                self.arm_pending_slider_commit(prev);
                self.emit_ipc(&mut effects, PanelToDaemon::FlushPendingSaves);
            }

            PanelMessage::OpacityChanged(raw_opacity) => {
                self.active_slider_drag = Some(ActiveSliderDrag::Opacity);
                self.pending_slider_commit = None;
                let clamped = normalize_opacity((f64::from(raw_opacity) * 100.0).round() / 100.0);
                if (self.snapshot.settings.opacity - clamped).abs() >= 0.005 {
                    self.snapshot.settings.opacity = clamped;
                    self.emit_ipc(
                        &mut effects,
                        PanelToDaemon::Command(PanelCommand::SetOpacity { opacity: clamped }),
                    );
                }
            }

            PanelMessage::OpacityReleased => {
                let prev = self
                    .active_slider_drag
                    .take()
                    .unwrap_or(ActiveSliderDrag::Opacity);
                self.arm_pending_slider_commit(prev);
                self.emit_ipc(&mut effects, PanelToDaemon::FlushPendingSaves);
            }

            PanelMessage::ToggleAlwaysOnTop(enabled) => {
                if self.snapshot.settings.always_on_top != enabled {
                    self.snapshot.settings.always_on_top = enabled;
                    self.emit_settings_update(&mut effects);
                }
            }

            PanelMessage::ToggleYieldOnFullscreen(enabled) => {
                if self.snapshot.settings.yield_on_fullscreen != enabled {
                    self.snapshot.settings.yield_on_fullscreen = enabled;
                    self.emit_settings_update(&mut effects);
                }
            }

            PanelMessage::ToggleClickThroughLocked(locked) => {
                if self.snapshot.settings.click_through_locked != locked {
                    self.snapshot.settings.click_through_locked = locked;
                    self.emit_ipc(
                        &mut effects,
                        PanelToDaemon::Command(PanelCommand::SetClickThroughLocked { locked }),
                    );
                }
            }

            PanelMessage::ToggleWhiteKeyboard(white) => {
                if self.snapshot.settings.white_keyboard != white {
                    self.snapshot.settings.white_keyboard = white;
                    self.emit_settings_update(&mut effects);
                }
            }

            PanelMessage::ToggleTrackpadEnabled(enabled) => {
                if self.snapshot.settings.trackpad_enabled != enabled {
                    self.snapshot.settings.trackpad_enabled = enabled;
                    self.emit_settings_update(&mut effects);
                }
            }

            PanelMessage::TogglePureDeskMode(hidden) => {
                if self.snapshot.settings.desk_peripherals_hidden() != hidden {
                    self.snapshot.settings.set_desk_peripherals_hidden(hidden);
                    self.emit_settings_update(&mut effects);
                }
            }

            PanelMessage::ToggleShowKeyBubbles(enabled) => {
                if self.snapshot.settings.show_key_bubbles != enabled {
                    self.snapshot.settings.show_key_bubbles = enabled;
                    self.emit_settings_update(&mut effects);
                }
            }

            PanelMessage::SelectRenderMode(mode) => {
                if self.snapshot.settings.render_mode_enum() != mode
                    || (mode == RenderMode::ThreeD
                        && self.snapshot.render_fallback_notice.is_some())
                {
                    self.snapshot.settings.set_render_mode_enum(mode);
                    self.snapshot.active_render_mode = mode;
                    if mode == RenderMode::TwoD {
                        self.snapshot.render_fallback_notice = None;
                    }
                    self.emit_ipc(
                        &mut effects,
                        PanelToDaemon::Command(PanelCommand::SetRenderMode { mode }),
                    );
                }
            }

            PanelMessage::TogglePlushFur3d(enabled) => {
                if self.snapshot.settings.plush_fur_3d_enabled() != enabled {
                    self.snapshot.settings.set_plush_fur_3d_enabled(enabled);
                    self.emit_ipc(
                        &mut effects,
                        PanelToDaemon::Command(PanelCommand::SetPlushFur3d { enabled }),
                    );
                }
            }

            PanelMessage::SelectKeyboardOrientation(orientation) => {
                if self.snapshot.settings.keyboard_orientation_mode() != orientation {
                    self.snapshot
                        .settings
                        .set_keyboard_orientation_mode(orientation);
                    self.emit_ipc(
                        &mut effects,
                        PanelToDaemon::Command(PanelCommand::SetKeyboardOrientation {
                            orientation,
                        }),
                    );
                }
            }

            PanelMessage::SelectTailKeyMode(mode) => {
                if self.snapshot.settings.tail_key_mode() != mode {
                    self.snapshot.settings.set_tail_key_mode(mode);
                    self.emit_ipc(
                        &mut effects,
                        PanelToDaemon::Command(PanelCommand::SetTailKeyMode { mode }),
                    );
                }
            }

            PanelMessage::SelectCollarColor(color) => {
                if self.snapshot.settings.collar_color() != color {
                    self.snapshot.settings.set_collar_color(color);
                    self.emit_settings_update(&mut effects);
                }
            }

            PanelMessage::CatNameTagInputChanged(value) => {
                self.cat_name_tag_input = value;
            }

            PanelMessage::SubmitCatNameTag => {
                let breed = self.snapshot.settings.cat_breed.clone();
                let changed = self
                    .snapshot
                    .settings
                    .set_cat_name_tag_name(&breed, &self.cat_name_tag_input);
                self.cat_name_tag_input = self.snapshot.settings.cat_name_tag_name(&breed);
                if changed {
                    self.emit_settings_update(&mut effects);
                }
            }

            PanelMessage::ToggleSoundEnabled(enabled) => {
                if self.snapshot.settings.sound_enabled != enabled {
                    self.snapshot.settings.sound_enabled = enabled;
                    self.emit_sound_update(&mut effects);
                }
            }

            PanelMessage::ToggleTypingSound(enabled) => {
                if self.snapshot.settings.typing_sound_enabled != enabled {
                    self.snapshot.settings.typing_sound_enabled = enabled;
                    self.emit_sound_update(&mut effects);
                }
            }

            PanelMessage::ToggleSoundMuted(muted) => {
                if self.snapshot.settings.sound_muted != muted {
                    self.snapshot.settings.sound_muted = muted;
                    self.emit_sound_update(&mut effects);
                }
            }

            PanelMessage::SoundVolumeChanged(raw_volume) => {
                self.active_slider_drag = Some(ActiveSliderDrag::SoundVolume);
                self.pending_slider_commit = None;
                let clamped =
                    normalize_sound_volume((f64::from(raw_volume) * 100.0).round() / 100.0);
                if (self.snapshot.settings.sound_volume - clamped).abs() >= 0.005 {
                    self.snapshot.settings.sound_volume = clamped;
                    self.emit_sound_update(&mut effects);
                }
            }

            PanelMessage::SoundVolumeReleased => {
                let prev = self
                    .active_slider_drag
                    .take()
                    .unwrap_or(ActiveSliderDrag::SoundVolume);
                self.arm_pending_slider_commit(prev);
                self.emit_ipc(&mut effects, PanelToDaemon::FlushPendingSaves);
            }

            PanelMessage::ToggleExpressionHotkeys(enabled) => {
                if self.snapshot.settings.expression_hotkeys != enabled {
                    self.snapshot.settings.expression_hotkeys = enabled;
                    self.emit_settings_update(&mut effects);
                }
            }

            PanelMessage::PauseHotkeyInputChanged(value) => {
                self.pause_hotkey_input = value;
            }

            PanelMessage::SubmitPauseHotkey => {
                let raw = self.pause_hotkey_input.trim();
                let clean = if raw.eq_ignore_ascii_case("none") || raw.eq_ignore_ascii_case("off") {
                    String::new()
                } else {
                    raw.to_string()
                };
                self.pause_hotkey_input = clean.clone();
                if self.snapshot.settings.pause_hotkey != clean {
                    self.snapshot.settings.pause_hotkey = clean.clone();
                    self.emit_ipc(
                        &mut effects,
                        PanelToDaemon::Command(PanelCommand::SetPauseHotkey { hotkey: clean }),
                    );
                }
            }

            PanelMessage::ToggleGuestTypingFeedback(enabled) => {
                if self.snapshot.settings.visit_guest_show_typing != enabled {
                    self.snapshot.settings.visit_guest_show_typing = enabled;
                    self.emit_ipc(
                        &mut effects,
                        PanelToDaemon::Command(PanelCommand::SetVisitGuestShowTyping { enabled }),
                    );
                }
            }

            PanelMessage::TogglePaused(paused) => {
                if self.snapshot.paused != paused {
                    self.snapshot.paused = paused;
                    self.emit_ipc(
                        &mut effects,
                        PanelToDaemon::Command(PanelCommand::SetPaused { paused }),
                    );
                }
            }

            PanelMessage::ResetPosition => {
                self.active_slider_drag = None;
                self.pending_slider_commit = None;
                self.snapshot.settings.x = None;
                self.snapshot.settings.y = None;
                self.emit_ipc(&mut effects, PanelToDaemon::ResetPosition);
            }

            PanelMessage::SelectWardrobeSlot(slot) => {
                self.active_slider_drag = None;
                self.pending_slider_commit = None;
                self.active_wardrobe_slot = slot;
            }

            PanelMessage::EquipWardrobeAccessory { slot, item_id } => {
                self.active_slider_drag = None;
                self.pending_slider_commit = None;
                self.active_wardrobe_slot = slot;
                let clean_item = item_id
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                if self.snapshot.wardrobe.equip_slot(slot, clean_item.clone()) {
                    self.emit_ipc(
                        &mut effects,
                        PanelToDaemon::Command(PanelCommand::EquipWardrobeSlot {
                            slot,
                            item_id: clean_item,
                        }),
                    );
                }
            }

            PanelMessage::ToggleWardrobeHeadset(enabled) => {
                if self.snapshot.wardrobe.set_headset_enabled(enabled) {
                    self.emit_ipc(
                        &mut effects,
                        PanelToDaemon::Command(PanelCommand::SetWardrobeHeadset { enabled }),
                    );
                }
            }

            PanelMessage::SelectWardrobeColor {
                slot,
                color,
                accent,
            } => {
                self.active_wardrobe_slot = slot;
                let clean_color = if color.trim().is_empty() {
                    String::new()
                } else {
                    let Some(c) = normalize_hex_color(&color) else {
                        return effects;
                    };
                    c
                };
                let clean_accent = if clean_color.is_empty() {
                    None
                } else {
                    match accent {
                        None => None,
                        Some(a) if a.trim().is_empty() => None,
                        Some(a) => {
                            let Some(va) = normalize_hex_color(&a) else {
                                return effects;
                            };
                            Some(va)
                        }
                    }
                };
                if self.snapshot.wardrobe.set_slot_color(
                    slot,
                    &clean_color,
                    clean_accent.as_deref(),
                ) {
                    self.emit_ipc(
                        &mut effects,
                        PanelToDaemon::Command(PanelCommand::SetWardrobeSlotColor {
                            slot,
                            color: clean_color,
                            accent: clean_accent,
                        }),
                    );
                }
            }

            PanelMessage::WardrobeOffsetXChanged(raw_x) => {
                let slot = self.active_wardrobe_slot;
                self.active_slider_drag = Some(ActiveSliderDrag::WardrobeTransform(slot));
                self.pending_slider_commit = None;
                let rounded = clamp_wardrobe_offset((raw_x * 100.0).round() / 100.0);
                let mut tf = self.snapshot.wardrobe.slot_transform(slot);
                if (tf.x - rounded).abs() >= 0.005 {
                    tf.x = rounded;
                    if self.snapshot.wardrobe.set_slot_transform(slot, tf) {
                        let applied = self.snapshot.wardrobe.slot_transform(slot);
                        self.emit_ipc(
                            &mut effects,
                            PanelToDaemon::Command(PanelCommand::SetWardrobeTransform {
                                slot,
                                transform: applied,
                            }),
                        );
                    }
                }
            }

            PanelMessage::WardrobeOffsetYChanged(raw_y) => {
                let slot = self.active_wardrobe_slot;
                self.active_slider_drag = Some(ActiveSliderDrag::WardrobeTransform(slot));
                self.pending_slider_commit = None;
                let rounded = clamp_wardrobe_offset((raw_y * 100.0).round() / 100.0);
                let mut tf = self.snapshot.wardrobe.slot_transform(slot);
                if (tf.y - rounded).abs() >= 0.005 {
                    tf.y = rounded;
                    if self.snapshot.wardrobe.set_slot_transform(slot, tf) {
                        let applied = self.snapshot.wardrobe.slot_transform(slot);
                        self.emit_ipc(
                            &mut effects,
                            PanelToDaemon::Command(PanelCommand::SetWardrobeTransform {
                                slot,
                                transform: applied,
                            }),
                        );
                    }
                }
            }

            PanelMessage::WardrobeScaleChanged(raw_scale) => {
                let slot = self.active_wardrobe_slot;
                self.active_slider_drag = Some(ActiveSliderDrag::WardrobeTransform(slot));
                self.pending_slider_commit = None;
                let rounded = clamp_wardrobe_scale((raw_scale * 100.0).round() / 100.0);
                let mut tf = self.snapshot.wardrobe.slot_transform(slot);
                if (tf.scale - rounded).abs() >= 0.005 {
                    tf.scale = rounded;
                    if self.snapshot.wardrobe.set_slot_transform(slot, tf) {
                        let applied = self.snapshot.wardrobe.slot_transform(slot);
                        self.emit_ipc(
                            &mut effects,
                            PanelToDaemon::Command(PanelCommand::SetWardrobeTransform {
                                slot,
                                transform: applied,
                            }),
                        );
                    }
                }
            }

            PanelMessage::WardrobeTransformReleased => {
                let slot = self.active_wardrobe_slot;
                let prev = self
                    .active_slider_drag
                    .take()
                    .unwrap_or(ActiveSliderDrag::WardrobeTransform(slot));
                self.arm_pending_slider_commit(prev);
                self.emit_ipc(&mut effects, PanelToDaemon::FlushPendingSaves);
            }

            PanelMessage::ResetWardrobeSlot(slot) => {
                self.active_slider_drag = None;
                self.pending_slider_commit = None;
                self.active_wardrobe_slot = slot;
                if self.snapshot.wardrobe.reset_slot(slot) {
                    self.emit_ipc(
                        &mut effects,
                        PanelToDaemon::Command(PanelCommand::ResetWardrobeSlot { slot }),
                    );
                }
            }

            PanelMessage::WardrobeGlbPathInputChanged(value) => {
                self.wardrobe_glb_path_input = value;
                self.wardrobe_glb_error = None;
            }

            PanelMessage::SubmitWardrobeGlbImport => {
                let normalized = normalize_local_asset_path(&self.wardrobe_glb_path_input);
                if normalized.is_empty() {
                    self.wardrobe_glb_error = Some(
                        "请输入本地 .glb 或 .png/.webp/.jpg 路径 · Enter a local .glb or .png/.webp/.jpg path"
                            .to_string(),
                    );
                    return effects;
                }
                let asset_path = Path::new(&normalized);
                let cmd = if has_glb_extension(asset_path) {
                    PanelCommand::ImportWardrobeGlb {
                        path: normalized,
                        slot: self.active_wardrobe_slot,
                        name: None,
                    }
                } else if has_sticker_extension(asset_path) {
                    PanelCommand::ImportWardrobeSticker {
                        path: normalized,
                        slot: self.active_wardrobe_slot,
                        name: None,
                    }
                } else {
                    self.wardrobe_glb_error = Some(
                        "仅支持导入 .glb (3D) 或 .png / .webp / .jpg 贴纸文件 (2D+3D) · Only .glb or .png/.webp/.jpg files are supported"
                            .to_string(),
                    );
                    return effects;
                };
                self.wardrobe_glb_path_input.clear();
                self.wardrobe_glb_error = None;
                self.snapshot.wardrobe_notice = None;
                self.emit_ipc(&mut effects, PanelToDaemon::Command(cmd));
            }

            PanelMessage::RemoveWardrobeImportedAccessory(item_id) => {
                let clean = item_id.trim().to_string();
                if !clean.is_empty() {
                    self.snapshot
                        .wardrobe
                        .remove_imported_accessory_in_memory(&clean);
                    self.wardrobe_glb_error = None;
                    self.emit_ipc(
                        &mut effects,
                        PanelToDaemon::Command(PanelCommand::RemoveWardrobeAccessory {
                            item_id: clean,
                        }),
                    );
                }
            }

            PanelMessage::ToggleHoverFadeMode(enabled) => {
                if self.snapshot.settings.hover_fade_enabled() != enabled {
                    self.snapshot.settings.set_hover_fade_enabled(enabled);
                    self.emit_ipc(
                        &mut effects,
                        PanelToDaemon::Command(PanelCommand::SetHoverFadeMode { enabled }),
                    );
                }
            }

            PanelMessage::ToggleAutostart(enabled) => {
                if self.snapshot.settings.autostart_enabled() != enabled {
                    self.snapshot.settings.set_autostart_enabled(enabled);
                    self.emit_ipc(
                        &mut effects,
                        PanelToDaemon::Command(PanelCommand::SetAutostart { enabled }),
                    );
                }
            }

            PanelMessage::ToggleIdlePurr(enabled) => {
                if self.snapshot.settings.idle_purr_enabled != enabled {
                    self.snapshot.settings.idle_purr_enabled = enabled;
                    self.emit_sound_update(&mut effects);
                }
            }

            PanelMessage::SelectExpression(expression) => {
                self.snapshot.active_expression = expression;
                self.emit_ipc(
                    &mut effects,
                    PanelToDaemon::Command(PanelCommand::SetExpression { expression }),
                );
            }

            PanelMessage::VisitNickInputChanged(value) => {
                self.visit_nick_input = value;
            }

            PanelMessage::SubmitVisitNick => {
                let clean: String = self
                    .visit_nick_input
                    .trim()
                    .chars()
                    .take(MAX_VISIT_NICK_CHARS)
                    .collect();
                if clean.is_empty() {
                    self.visit_nick_input = self.snapshot.visit.my_nick.clone();
                } else {
                    self.visit_nick_input = clean.clone();
                    if self.snapshot.visit.my_nick != clean {
                        self.snapshot.visit.my_nick = clean.clone();
                        self.emit_ipc(
                            &mut effects,
                            PanelToDaemon::Command(PanelCommand::VisitUpdateNick { nick: clean }),
                        );
                    }
                }
            }

            PanelMessage::SelectCompanionProp(prop) => {
                if self.snapshot.visit.my_prop != prop {
                    self.snapshot.visit.my_prop = prop;
                    self.emit_ipc(
                        &mut effects,
                        PanelToDaemon::Command(PanelCommand::VisitSetProp { prop }),
                    );
                }
            }

            PanelMessage::OpenInlineChat { guest } => {
                self.emit_ipc(
                    &mut effects,
                    PanelToDaemon::Command(PanelCommand::OpenInlineChat { guest }),
                );
            }

            PanelMessage::ToggleVisitConnection => {
                let cmd = match self.snapshot.visit.connection {
                    VisitConnectionState::Offline => PanelCommand::VisitConnect,
                    VisitConnectionState::Connecting
                    | VisitConnectionState::Online
                    | VisitConnectionState::Reconnecting => PanelCommand::VisitDisconnect,
                };
                self.emit_ipc(&mut effects, PanelToDaemon::Command(cmd));
            }

            PanelMessage::CopyOwnUid => {
                let uid = self.snapshot.visit.my_uid.trim().to_string();
                if !uid.is_empty() {
                    self.uid_copied_feedback = true;
                    effects.push(PanelEffect::CopyToClipboard(uid));
                }
            }

            PanelMessage::SelectDoorPolicy(policy) => {
                if self.door_policy != policy {
                    self.door_policy = policy;
                    policy.apply_to_settings(&mut self.snapshot.settings);
                    self.emit_ipc(&mut effects, PanelToDaemon::SetDoorPolicy(policy));
                }
            }

            PanelMessage::FriendUidInputChanged(value) => {
                self.add_friend_uid_input = value;
                self.add_friend_error = None;
            }

            PanelMessage::FriendNoteInputChanged(value) => {
                self.add_friend_note_input = value;
            }

            PanelMessage::SubmitAddFriend => {
                let raw = self.add_friend_uid_input.trim();
                if raw.is_empty() {
                    return effects;
                }
                match normalize_friend_uid_input(raw) {
                    Some(uid) => {
                        if !self.snapshot.visit.my_uid.is_empty()
                            && uid.eq_ignore_ascii_case(self.snapshot.visit.my_uid.trim())
                        {
                            self.add_friend_error =
                                Some("不能添加自己的 UID · Cannot add your own UID".to_string());
                            return effects;
                        }
                        let note: String = self
                            .add_friend_note_input
                            .trim()
                            .chars()
                            .take(MAX_FRIEND_NOTE_CHARS)
                            .collect();
                        self.add_friend_uid_input.clear();
                        self.add_friend_note_input.clear();
                        self.add_friend_error = None;
                        self.emit_ipc(
                            &mut effects,
                            PanelToDaemon::Command(PanelCommand::VisitSendFriendRequest {
                                target_uid: uid,
                                note,
                            }),
                        );
                    }
                    None => {
                        self.add_friend_error =
                            Some("UID 格式无效（如 KC-7K9M3P2）· Invalid UID format".to_string());
                    }
                }
            }

            PanelMessage::ReplyFriendRequest {
                req_id,
                from_uid,
                accept,
            } => {
                self.snapshot.visit.pending_friend_requests.retain(|r| {
                    !(r.req_id == req_id || r.from_uid.eq_ignore_ascii_case(&from_uid))
                });
                self.emit_ipc(
                    &mut effects,
                    PanelToDaemon::Command(PanelCommand::VisitReplyFriendRequest {
                        req_id,
                        from_uid,
                        accept,
                    }),
                );
            }

            PanelMessage::KnockFriend(target_uid) => {
                let clean = target_uid.trim();
                if !clean.is_empty() {
                    self.emit_ipc(
                        &mut effects,
                        PanelToDaemon::Command(PanelCommand::VisitKnock {
                            target_uid: clean.to_string(),
                        }),
                    );
                }
            }

            PanelMessage::CancelOutgoingKnock => {
                self.emit_ipc(
                    &mut effects,
                    PanelToDaemon::Command(PanelCommand::VisitCancelKnock),
                );
            }

            PanelMessage::ReplyIncomingKnock(accept) => {
                self.emit_ipc(
                    &mut effects,
                    PanelToDaemon::Command(PanelCommand::VisitReplyKnock { accept }),
                );
            }

            PanelMessage::RemoveFriend(uid) => {
                let clean = uid.trim();
                if !clean.is_empty() {
                    self.snapshot.visit.friends.retain(|f| f.uid != clean);
                    self.emit_ipc(
                        &mut effects,
                        PanelToDaemon::Command(PanelCommand::VisitRemoveFriend {
                            uid: clean.to_string(),
                        }),
                    );
                }
            }

            PanelMessage::RefreshFriends => {
                self.emit_ipc(
                    &mut effects,
                    PanelToDaemon::Command(PanelCommand::VisitRefreshFriends),
                );
            }

            PanelMessage::SelectDockMode(mode) => {
                if self.snapshot.visit.dock_mode != mode {
                    self.snapshot.visit.dock_mode = mode;
                    self.emit_ipc(
                        &mut effects,
                        PanelToDaemon::Command(PanelCommand::VisitSetDockMode { mode }),
                    );
                }
            }

            PanelMessage::LeaveVisit => {
                self.emit_ipc(
                    &mut effects,
                    PanelToDaemon::Command(PanelCommand::VisitLeave),
                );
            }

            PanelMessage::ChatInputChanged(text) => {
                self.chat_input = text;
            }

            PanelMessage::SubmitChat => {
                let trimmed: String = self
                    .chat_input
                    .trim()
                    .chars()
                    .take(MAX_CHAT_INPUT_CHARS)
                    .collect();
                if !trimmed.is_empty() {
                    self.chat_input.clear();
                    self.emit_ipc(&mut effects, PanelToDaemon::send_chat(trimmed));
                }
            }

            PanelMessage::WindowOpened { width, height } => {
                let clamped = clamp_panel_size(f64::from(width), f64::from(height));
                self.live_window_size = clamped;
                self.last_persisted_size = clamped;
            }

            PanelMessage::WindowResized { width, height } => {
                let (cw, ch) = clamp_panel_size(f64::from(width), f64::from(height));
                self.live_window_size = (cw, ch);

                let dw = (cw - self.last_persisted_size.0).abs();
                let dh = (ch - self.last_persisted_size.1).abs();
                if dw >= RESIZE_PERSIST_THRESHOLD_PX || dh >= RESIZE_PERSIST_THRESHOLD_PX {
                    self.last_persisted_size = (cw, ch);
                    self.snapshot.settings.menu_width = Some(cw);
                    self.snapshot.settings.menu_height = Some(ch);
                    self.emit_ipc(
                        &mut effects,
                        PanelToDaemon::PanelResized {
                            width: cw,
                            height: ch,
                        },
                    );
                }
            }

            PanelMessage::WindowRescaled(scale_factor) => {
                let clamped = sanitize_scale_factor(scale_factor);
                if self
                    .window_scale_factor
                    .is_none_or(|prev| (prev - clamped).abs() > 1e-4)
                {
                    self.window_scale_factor = Some(clamped);
                }
            }

            PanelMessage::WindowFocused => {
                self.has_focused = true;
            }

            PanelMessage::WindowUnfocused => {
                let was_dragging = self.active_slider_drag.take().is_some();
                self.pending_slider_commit = None;
                if was_dragging {
                    self.emit_ipc(&mut effects, PanelToDaemon::FlushPendingSaves);
                }
                if self.has_focused && !self.snapshot.settings.menu_pinned {
                    effects.push(PanelEffect::ExitPanel);
                }
            }

            PanelMessage::WindowCloseRequested | PanelMessage::IpcCloseRequested => {
                let was_dragging = self.active_slider_drag.take().is_some();
                self.pending_slider_commit = None;
                if was_dragging {
                    self.emit_ipc(&mut effects, PanelToDaemon::FlushPendingSaves);
                }
                effects.push(PanelEffect::ExitPanel);
            }

            PanelMessage::IpcFocusTabReceived(target) => {
                self.active_slider_drag = None;
                self.pending_slider_commit = None;
                self.active_tab = PanelTab::from(target);
                self.uid_copied_feedback = false;
            }

            PanelMessage::WindowFileHovered(_path) => {
                self.wardrobe_file_hovered = true;
            }

            PanelMessage::WindowFilesHoveredLeft => {
                self.wardrobe_file_hovered = false;
            }

            PanelMessage::WindowFileDropped(path) => {
                self.wardrobe_file_hovered = false;
                self.active_tab = PanelTab::Wardrobe;
                let path_str = path.to_string_lossy().into_owned();
                let cmd = if has_glb_extension(&path) {
                    PanelCommand::ImportWardrobeGlb {
                        path: path_str,
                        slot: self.active_wardrobe_slot,
                        name: None,
                    }
                } else if has_sticker_extension(&path) {
                    PanelCommand::ImportWardrobeSticker {
                        path: path_str,
                        slot: self.active_wardrobe_slot,
                        name: None,
                    }
                } else {
                    let fname = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or(path_str);
                    self.wardrobe_glb_error = Some(format!(
                        "不支持的文件格式（{fname}）：仅支持拖入 .glb (3D) 或 .png / .webp / .jpg 贴纸 (2D+3D) · Unsupported file; expected .glb or .png/.webp/.jpg"
                    ));
                    return effects;
                };
                self.wardrobe_glb_error = None;
                self.snapshot.wardrobe_notice = None;
                self.emit_ipc(&mut effects, PanelToDaemon::Command(cmd));
            }

            PanelMessage::IpcSnapshotReceived(mut incoming) => {
                incoming.settings.normalize();
                incoming.wardrobe.normalize();

                // 1. Preserve live optimistic slider value while the user is actively dragging
                match self.active_slider_drag {
                    Some(ActiveSliderDrag::Scale) => {
                        incoming.settings.scale = self.snapshot.settings.scale;
                    }
                    Some(ActiveSliderDrag::Opacity) => {
                        incoming.settings.opacity = self.snapshot.settings.opacity;
                    }
                    Some(ActiveSliderDrag::SoundVolume) => {
                        incoming.settings.sound_volume = self.snapshot.settings.sound_volume;
                    }
                    Some(ActiveSliderDrag::WardrobeTransform(slot)) => {
                        let local_tf = self.snapshot.wardrobe.slot_transform(slot);
                        incoming.wardrobe.set_slot_transform(slot, local_tf);
                    }
                    None => {
                        // 2. Guard against in-flight pre-release snapshots still sitting in the
                        //    socket buffer right after finger lift until the daemon echoes the
                        //    committed value or the short post-release grace window expires.
                        if let Some(mut commit) = self.pending_slider_commit {
                            let within_grace = Instant::now()
                                .saturating_duration_since(commit.released_at)
                                < POST_RELEASE_COMMIT_GRACE
                                && commit.remaining_skips > 0;

                            let confirmed = match commit.target {
                                PendingSliderValue::Scale(v) => {
                                    (incoming.settings.scale - v).abs() < 0.005
                                }
                                PendingSliderValue::Opacity(v) => {
                                    (incoming.settings.opacity - v).abs() < 0.005
                                }
                                PendingSliderValue::SoundVolume(v) => {
                                    (incoming.settings.sound_volume - v).abs() < 0.005
                                }
                                PendingSliderValue::WardrobeTransform { slot, transform } => {
                                    let inc = incoming.wardrobe.slot_transform(slot);
                                    (inc.x - transform.x).abs() < 0.005
                                        && (inc.y - transform.y).abs() < 0.005
                                        && (inc.scale - transform.scale).abs() < 0.005
                                }
                            };

                            if confirmed || !within_grace {
                                self.pending_slider_commit = None;
                            } else {
                                commit.remaining_skips -= 1;
                                self.pending_slider_commit = Some(commit);
                                match commit.target {
                                    PendingSliderValue::Scale(v) => {
                                        incoming.settings.scale = v;
                                    }
                                    PendingSliderValue::Opacity(v) => {
                                        incoming.settings.opacity = v;
                                    }
                                    PendingSliderValue::SoundVolume(v) => {
                                        incoming.settings.sound_volume = v;
                                    }
                                    PendingSliderValue::WardrobeTransform { slot, transform } => {
                                        incoming.wardrobe.set_slot_transform(slot, transform);
                                    }
                                }
                            }
                        }
                    }
                }

                let was_connected = self.daemon_connected;
                self.daemon_connected = true;
                if was_connected && *incoming == self.snapshot {
                    return effects;
                }

                self.door_policy = DoorPolicy::from_settings(&incoming.settings);
                let prev_saved_tag = self
                    .snapshot
                    .settings
                    .cat_name_tag_name(&self.snapshot.settings.cat_breed);
                let next_saved_tag = incoming
                    .settings
                    .cat_name_tag_name(&incoming.settings.cat_breed);
                if incoming.settings.cat_breed != self.snapshot.settings.cat_breed
                    || next_saved_tag != prev_saved_tag
                {
                    self.cat_name_tag_input = next_saved_tag;
                }
                if incoming.settings.pause_hotkey != self.snapshot.settings.pause_hotkey {
                    self.pause_hotkey_input = incoming.settings.pause_hotkey.clone();
                }
                if incoming.settings.niri_hide_app_ids()
                    != self.snapshot.settings.niri_hide_app_ids()
                {
                    self.niri_hide_app_ids_input = incoming.settings.niri_hide_app_ids().join(", ");
                }
                if incoming.visit.my_nick != self.snapshot.visit.my_nick {
                    self.visit_nick_input = incoming.visit.my_nick.clone();
                }
                if let (Some(w), Some(h)) =
                    (incoming.settings.menu_width, incoming.settings.menu_height)
                {
                    self.last_persisted_size = clamp_panel_size(w, h);
                }
                if incoming.wardrobe_notice.is_some() {
                    self.wardrobe_glb_error = None;
                }
                self.snapshot = *incoming;
            }

            PanelMessage::IpcDisconnected => {
                self.active_slider_drag = None;
                self.pending_slider_commit = None;
                self.daemon_connected = false;
            }
        }

        effects
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurocat_core::ipc::{PendingFriendRequest, VisitFriendSummary, VisitStatusSummary};

    #[test]
    fn tab_switching_and_pin_toggle_suppresses_blur_autohide() {
        let mut model = PanelModel::default();
        assert_eq!(model.active_tab, PanelTab::Settings);
        assert!(!model.is_pinned());

        // Switch to Visit tab
        let effects = model.update(PanelMessage::SelectTab(PanelTab::Visit));
        assert!(effects.is_empty());
        assert_eq!(model.active_tab, PanelTab::Visit);

        // Unpinned focus loss -> auto-exits panel
        let blur_unpinned = model.update(PanelMessage::WindowUnfocused);
        assert_eq!(blur_unpinned, vec![PanelEffect::ExitPanel]);

        // Pin -> persists SetPinned(true) via IPC and suppresses blur auto-hide
        let pin_effects = model.update(PanelMessage::TogglePinned);
        assert!(model.is_pinned());
        assert_eq!(
            pin_effects,
            vec![PanelEffect::SendIpc(PanelToDaemon::SetPinned(true))]
        );

        let blur_pinned = model.update(PanelMessage::WindowUnfocused);
        assert!(blur_pinned.is_empty(), "pinned panel must not exit on blur");

        // Explicit window close always exits even when pinned
        let close_pinned = model.update(PanelMessage::WindowCloseRequested);
        assert_eq!(close_pinned, vec![PanelEffect::ExitPanel]);
    }

    #[test]
    fn resize_enforces_4px_threshold_and_clamps_to_260_720_by_360_1100() {
        let mut model = PanelModel::default();
        let _ = model.update(PanelMessage::WindowOpened {
            width: 400.0,
            height: 600.0,
        });
        assert_eq!(model.last_persisted_size, (400.0, 600.0));

        // Sub-4px jitter (< 4px on both axes) -> updates live size, emits zero IPC traffic
        let jitter_effects = model.update(PanelMessage::WindowResized {
            width: 403.5,
            height: 597.0,
        });
        assert!(jitter_effects.is_empty());
        assert_eq!(model.live_window_size, (403.5, 597.0));
        assert_eq!(model.last_persisted_size, (400.0, 600.0));

        // Real resize >= 4px -> persists clamped size via IPC
        let resize_effects = model.update(PanelMessage::WindowResized {
            width: 404.0,
            height: 600.0,
        });
        assert_eq!(
            resize_effects,
            vec![PanelEffect::SendIpc(PanelToDaemon::PanelResized {
                width: 404.0,
                height: 600.0,
            })]
        );
        assert_eq!(model.snapshot.settings.menu_width, Some(404.0));

        // Below minimum -> clamped to 260 x 360
        let too_small = model.update(PanelMessage::WindowResized {
            width: 180.0,
            height: 240.0,
        });
        assert_eq!(
            too_small,
            vec![PanelEffect::SendIpc(PanelToDaemon::PanelResized {
                width: 260.0,
                height: 360.0,
            })]
        );
        assert!(model.is_compact_width());

        // Above maximum -> clamped to 720 x 1100
        let too_large = model.update(PanelMessage::WindowResized {
            width: 1200.0,
            height: 1600.0,
        });
        assert_eq!(
            too_large,
            vec![PanelEffect::SendIpc(PanelToDaemon::PanelResized {
                width: 720.0,
                height: 1100.0,
            })]
        );
        assert!(!model.is_compact_width());
    }

    #[test]
    fn settings_controls_clamp_ranges_emit_commands_and_reset_position() {
        let mut model = PanelModel::default();
        model.snapshot.settings.x = Some(840);
        model.snapshot.settings.y = Some(520);

        // Breed selection
        let breed_fx = model.update(PanelMessage::SelectBreed("ragdoll".to_string()));
        assert_eq!(
            breed_fx,
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::SetBreed {
                    breed: "ragdoll".to_string()
                }
            ))]
        );

        // Scale & opacity clamping
        let scale_fx = model.update(PanelMessage::ScaleChanged(9.0));
        assert_eq!(
            scale_fx,
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::SetScale { scale: 2.5 }
            ))]
        );
        let opacity_fx = model.update(PanelMessage::OpacityChanged(0.05));
        assert_eq!(
            opacity_fx,
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::SetOpacity { opacity: 0.2 }
            ))]
        );

        // Guest Typing Feedback toggle
        let typing_fx = model.update(PanelMessage::ToggleGuestTypingFeedback(false));
        assert_eq!(
            typing_fx,
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::SetVisitGuestShowTyping { enabled: false }
            ))]
        );

        // Sound toggles & soundVolume slider
        let sound_fx = model.update(PanelMessage::ToggleTypingSound(true));
        assert_eq!(
            sound_fx,
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::SetSoundConfig {
                    sound_enabled: true,
                    typing_sound_enabled: true,
                    idle_purr_enabled: false,
                    sound_muted: false,
                    sound_volume: 1.0,
                }
            ))]
        );
        let vol_fx = model.update(PanelMessage::SoundVolumeChanged(0.45));
        assert_eq!(
            vol_fx,
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::SetSoundConfig {
                    sound_enabled: true,
                    typing_sound_enabled: true,
                    idle_purr_enabled: false,
                    sound_muted: false,
                    sound_volume: 0.45,
                }
            ))]
        );

        // Expression hotkeys toggle & pauseHotkey input submission
        let expr_fx = model.update(PanelMessage::ToggleExpressionHotkeys(false));
        assert!(!model.snapshot.settings.expression_hotkeys);
        assert_eq!(expr_fx.len(), 1);

        let _ = model.update(PanelMessage::PauseHotkeyInputChanged(
            "  Ctrl+Alt+P  ".to_string(),
        ));
        let hk_fx = model.update(PanelMessage::SubmitPauseHotkey);
        assert_eq!(model.snapshot.settings.pause_hotkey, "Ctrl+Alt+P");
        assert_eq!(
            hk_fx,
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::SetPauseHotkey {
                    hotkey: "Ctrl+Alt+P".to_string(),
                }
            ))]
        );

        // Reset position clears x/y and emits ResetPosition
        let reset_fx = model.update(PanelMessage::ResetPosition);
        assert_eq!(model.snapshot.settings.x, None);
        assert_eq!(model.snapshot.settings.y, None);
        assert_eq!(
            reset_fx,
            vec![PanelEffect::SendIpc(PanelToDaemon::ResetPosition)]
        );
    }

    #[test]
    fn desk_customization_controls_update_settings_switch_breed_tags_and_preserve_extra() {
        use kurocat_core::CollarColor;
        use serde_json::json;

        let mut snap = DaemonSnapshot::default();
        snap.settings.cat_breed = "ragdoll".to_string();
        snap.settings.extra.insert(
            "catNameTags".to_string(),
            json!({
                "ragdoll": { "hidden": true, "name": "糯米", "material": "rose" },
                "black": { "hidden": false, "name": "煤球", "material": "gold" }
            }),
        );
        snap.settings
            .extra
            .insert("unknownFutureField".to_string(), json!("untouched"));

        let mut model = PanelModel::from_snapshot(snap);
        assert_eq!(model.cat_name_tag_input, "糯米");

        // 1. Toggle trackpadEnabled, pure desk mode (deskPeripheralsHidden), showKeyBubbles, and collarColor
        assert_eq!(
            model
                .update(PanelMessage::ToggleTrackpadEnabled(true))
                .len(),
            1
        );
        assert!(model.snapshot.settings.trackpad_enabled);

        assert_eq!(
            model.update(PanelMessage::TogglePureDeskMode(true)).len(),
            1
        );
        assert!(model.snapshot.settings.desk_peripherals_hidden());

        assert_eq!(
            model
                .update(PanelMessage::ToggleShowKeyBubbles(false))
                .len(),
            1
        );
        assert!(!model.snapshot.settings.show_key_bubbles);

        assert_eq!(
            model
                .update(PanelMessage::SelectCollarColor(CollarColor::Green))
                .len(),
            1
        );
        assert_eq!(model.snapshot.settings.collar_color(), CollarColor::Green);

        // 2. Edit ragdoll's name tag -> preserves hidden=true & material="rose"
        let _ = model.update(PanelMessage::CatNameTagInputChanged(
            "  糯米小团  ".to_string(),
        ));
        let tag_fx = model.update(PanelMessage::SubmitCatNameTag);
        assert_eq!(tag_fx.len(), 1);
        assert_eq!(model.cat_name_tag_input, "糯米小团");
        assert_eq!(
            model.snapshot.settings.extra["catNameTags"]["ragdoll"]["hidden"],
            json!(true)
        );
        assert_eq!(
            model.snapshot.settings.extra["catNameTags"]["ragdoll"]["material"],
            json!("rose")
        );

        // 3. Switching breed to "black" automatically loads black's name tag ("煤球") into the input!
        let _ = model.update(PanelMessage::SelectBreed("black".to_string()));
        assert_eq!(model.cat_name_tag_input, "煤球");

        // 4. Unrelated incoming snapshot does not clobber in-progress IME typing in cat_name_tag_input
        let _ = model.update(PanelMessage::CatNameTagInputChanged(
            "正在输入黑猫".to_string(),
        ));
        let mut incoming = model.snapshot.clone();
        incoming.visit.rtt_ms = Some(18);
        let _ = model.update(PanelMessage::IpcSnapshotReceived(Box::new(incoming)));
        assert_eq!(model.cat_name_tag_input, "正在输入黑猫");

        // Unknown top-level field survived every desk customization mutation
        assert_eq!(
            model.snapshot.settings.extra.get("unknownFutureField"),
            Some(&json!("untouched"))
        );
    }

    #[test]
    fn visit_controls_door_policy_friend_uid_dock_mode_and_chat_submission() {
        let snap = DaemonSnapshot {
            visit: VisitStatusSummary {
                my_uid: "KC-7K9M3P2".to_string(),
                my_nick: "小黑".to_string(),
                connection: VisitConnectionState::Online,
                phase: VisitSessionPhase::Visiting,
                rtt_ms: Some(28),
                online_count: 142,
                active_guest_uid: Some("KC-9P4Q2W8".to_string()),
                active_guest_nick: Some("布偶".to_string()),
                pending_friend_requests: vec![PendingFriendRequest {
                    req_id: "req-101".to_string(),
                    from_uid: "KC-2B3C4D5".to_string(),
                    from_nick: "橘猫".to_string(),
                    note: "加个好友喵".to_string(),
                }],
                friends: vec![VisitFriendSummary {
                    uid: "KC-9P4Q2W8".to_string(),
                    nick: "布偶".to_string(),
                    remark: None,
                    breed: Some("ragdoll".to_string()),
                    online: true,
                }],
                ..Default::default()
            },
            ..Default::default()
        };
        let mut model = PanelModel::from_snapshot(snap);

        // Copy UID
        assert_eq!(
            model.update(PanelMessage::CopyOwnUid),
            vec![PanelEffect::CopyToClipboard("KC-7K9M3P2".to_string())]
        );
        assert!(model.uid_copied_feedback);

        // Door policy selection -> open / closed
        assert_eq!(
            model.update(PanelMessage::SelectDoorPolicy(DoorPolicy::Open)),
            vec![PanelEffect::SendIpc(PanelToDaemon::SetDoorPolicy(
                DoorPolicy::Open
            ))]
        );
        assert_eq!(
            DoorPolicy::from_settings(&model.snapshot.settings),
            DoorPolicy::Open
        );

        // Add Friend rejects own UID and digit-starting non-KC strings, sends VisitSendFriendRequest
        let _ = model.update(PanelMessage::FriendUidInputChanged("kc7k9m3p2".to_string()));
        assert!(model.update(PanelMessage::SubmitAddFriend).is_empty());
        assert!(model.add_friend_error.is_some());

        let _ = model.update(PanelMessage::FriendUidInputChanged("9bad".to_string()));
        assert!(model.update(PanelMessage::SubmitAddFriend).is_empty());
        assert!(model.add_friend_error.is_some());

        let _ = model.update(PanelMessage::FriendUidInputChanged(" 9p4q2w8 ".to_string()));
        let _ = model.update(PanelMessage::FriendNoteInputChanged(
            "  一起云自习呀  ".to_string(),
        ));
        let add_fx = model.update(PanelMessage::SubmitAddFriend);
        assert!(model.add_friend_uid_input.is_empty());
        assert!(model.add_friend_note_input.is_empty());
        assert!(model.add_friend_error.is_none());
        assert_eq!(
            add_fx,
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::VisitSendFriendRequest {
                    target_uid: "KC-9P4Q2W8".to_string(),
                    note: "一起云自习呀".to_string(),
                }
            ))]
        );

        // Accept pending UID friend request emits VisitReplyFriendRequest and removes pending entry
        let reply_fx = model.update(PanelMessage::ReplyFriendRequest {
            req_id: "req-101".to_string(),
            from_uid: "KC-2B3C4D5".to_string(),
            accept: true,
        });
        assert!(model.snapshot.visit.pending_friend_requests.is_empty());
        assert_eq!(
            reply_fx,
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::VisitReplyFriendRequest {
                    req_id: "req-101".to_string(),
                    from_uid: "KC-2B3C4D5".to_string(),
                    accept: true,
                }
            ))]
        );

        // Dock mode selection
        assert_eq!(
            model.update(PanelMessage::SelectDockMode(GuestDockMode::StackHostTop)),
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::VisitSetDockMode {
                    mode: GuestDockMode::StackHostTop
                }
            ))]
        );

        // Quick chat submission (Chinese fcitx5 text) trims & clears input; ignores empty
        let _ = model.update(PanelMessage::ChatInputChanged("   ".to_string()));
        assert!(model.update(PanelMessage::SubmitChat).is_empty());

        let _ = model.update(PanelMessage::ChatInputChanged(
            "  今天一起摸鱼敲代码呀！  ".to_string(),
        ));
        let chat_fx = model.update(PanelMessage::SubmitChat);
        assert!(model.chat_input.is_empty());
        assert_eq!(
            chat_fx,
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::VisitSendChat {
                    text: "今天一起摸鱼敲代码呀！".to_string()
                }
            ))]
        );
    }

    #[test]
    fn snapshot_sync_preserves_in_progress_text_inputs_and_builds_status_banners() {
        let mut model = PanelModel::default();
        let _ = model.update(PanelMessage::ChatInputChanged("正在输入中文".to_string()));
        let _ = model.update(PanelMessage::FriendUidInputChanged("KC-234".to_string()));

        let mut incoming = DaemonSnapshot {
            overlay_mode: OverlayMode::GracefulFallback,
            global_input_active: false,
            status_notice: Some(
                "Cannot read /dev/input/event* (permission denied). Add user to input group."
                    .to_string(),
            ),
            ..Default::default()
        };
        DoorPolicy::Closed.apply_to_settings(&mut incoming.settings);

        let fx = model.update(PanelMessage::IpcSnapshotReceived(Box::new(incoming)));
        assert!(fx.is_empty());
        assert_eq!(model.chat_input, "正在输入中文");
        assert_eq!(model.add_friend_uid_input, "KC-234");
        assert_eq!(model.door_policy, DoorPolicy::Closed);

        let banners = model.settings_status_banners();
        assert!(banners
            .iter()
            .any(|b| b.kind == StatusBannerKind::GracefulFallback));
        assert!(banners
            .iter()
            .any(|b| b.kind == StatusBannerKind::EvdevInputHint
                && b.detail.contains("permission denied")));

        // Disconnect suppresses subsequent IPC sends cleanly without panicking
        let _ = model.update(PanelMessage::IpcDisconnected);
        assert!(!model.daemon_connected);
        assert!(model
            .settings_status_banners()
            .iter()
            .any(|b| b.kind == StatusBannerKind::DaemonDisconnected));
        assert!(model.update(PanelMessage::ResetPosition).is_empty());
    }

    #[test]
    fn remaining_toggles_visit_actions_and_wayland_initial_focus_guard_work() {
        let mut model = PanelModel::default().with_runtime_launch_defaults(PanelThemeMode::Dark);
        assert!(!model.has_focused);

        // Pre-focus Wayland Unfocused configure must not prematurely exit on launch
        assert!(model.update(PanelMessage::WindowUnfocused).is_empty());
        let _ = model.update(PanelMessage::WindowFocused);
        assert!(model.has_focused);
        assert_eq!(
            model.update(PanelMessage::WindowUnfocused),
            vec![PanelEffect::ExitPanel]
        );

        // Theme toggle
        let _ = model.update(PanelMessage::ToggleTheme);
        assert_eq!(model.theme_mode, PanelThemeMode::Light);

        // Window & keyboard toggles
        assert_eq!(
            model.update(PanelMessage::ToggleAlwaysOnTop(false)).len(),
            1
        );
        assert!(!model.snapshot.settings.always_on_top);
        assert_eq!(
            model
                .update(PanelMessage::ToggleYieldOnFullscreen(true))
                .len(),
            1
        );
        assert!(model.snapshot.settings.yield_on_fullscreen);
        assert_eq!(
            model.update(PanelMessage::ToggleClickThroughLocked(true)),
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::SetClickThroughLocked { locked: true }
            ))]
        );
        assert_eq!(
            model.update(PanelMessage::ToggleWhiteKeyboard(true)).len(),
            1
        );
        assert!(model.snapshot.settings.white_keyboard);
        assert_eq!(
            model.update(PanelMessage::ToggleSoundEnabled(false)).len(),
            1
        );
        assert_eq!(model.update(PanelMessage::ToggleSoundMuted(true)).len(), 1);
        assert_eq!(
            model.update(PanelMessage::TogglePaused(true)),
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::SetPaused { paused: true }
            ))]
        );

        // Visit knock / reply / cancel / leave / refresh / remove / connect
        assert_eq!(
            model.update(PanelMessage::ToggleVisitConnection),
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::VisitConnect
            ))]
        );
        assert_eq!(
            model.update(PanelMessage::KnockFriend("KC-9P4Q2W8".to_string())),
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::VisitKnock {
                    target_uid: "KC-9P4Q2W8".to_string()
                }
            ))]
        );
        assert_eq!(
            model.update(PanelMessage::CancelOutgoingKnock),
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::VisitCancelKnock
            ))]
        );
        assert_eq!(
            model.update(PanelMessage::ReplyIncomingKnock(true)),
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::VisitReplyKnock { accept: true }
            ))]
        );
        assert_eq!(
            model.update(PanelMessage::RemoveFriend("KC-9P4Q2W8".to_string())),
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::VisitRemoveFriend {
                    uid: "KC-9P4Q2W8".to_string()
                }
            ))]
        );
        assert_eq!(
            model.update(PanelMessage::RefreshFriends),
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::VisitRefreshFriends
            ))]
        );
        assert_eq!(
            model.update(PanelMessage::LeaveVisit),
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::VisitLeave
            ))]
        );
    }

    #[test]
    fn monitor_selector_projects_auto_connected_and_offline_outputs_and_emits_affinity_commands() {
        use kurocat_core::ipc::ConnectedOutput;

        let snap = DaemonSnapshot {
            connected_outputs: vec![
                ConnectedOutput {
                    name: "eDP-1".to_string(),
                    description: Some("Built-in".to_string()),
                    logical_width: 1440,
                    logical_height: 900,
                    scale: 2.6667,
                },
                ConnectedOutput {
                    name: "DP-2".to_string(),
                    description: Some("External 4K".to_string()),
                    logical_width: 2560,
                    logical_height: 1440,
                    scale: 1.5,
                },
            ],
            active_output: Some("eDP-1".to_string()),
            ..Default::default()
        };

        let mut model = PanelModel::from_snapshot(snap);

        // 1. Default Auto (displayId: None) -> Auto selected, 2 connected outputs, no offline warning
        let opts0 = model.monitor_options();
        assert_eq!(opts0.len(), 3);
        assert_eq!(opts0[0].display_id, None);
        assert!(opts0[0].selected);
        assert!(!opts0[0].offline);
        assert_eq!(opts0[1].display_id.as_deref(), Some("eDP-1"));
        assert!(!opts0[1].selected);
        assert_eq!(opts0[2].display_id.as_deref(), Some("DP-2"));
        assert!(!opts0[2].selected);
        assert!(model.offline_output_notice().is_none());

        // 2. User selects DP-2 -> emits SetOutputAffinity { display_id: Some("DP-2") }
        let pin_fx = model.update(PanelMessage::SelectOutputAffinity(Some("DP-2".to_string())));
        assert_eq!(model.snapshot.settings.display_id.as_deref(), Some("DP-2"));
        assert_eq!(
            pin_fx,
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::SetOutputAffinity {
                    display_id: Some("DP-2".to_string()),
                }
            ))]
        );
        let opts1 = model.monitor_options();
        assert!(opts1[2].selected);
        assert!(!opts1[2].offline);

        // 3. Hot-unplug snapshot arrives: DP-2 gone, active_output temporarily fell back to eDP-1,
        //    saved displayId preserved -> DP-2 appears as selected+offline with clear notice!
        let mut unplugged_snap = model.snapshot.clone();
        unplugged_snap
            .connected_outputs
            .retain(|o| o.name != "DP-2");
        unplugged_snap.active_output = Some("eDP-1".to_string());
        let _ = model.update(PanelMessage::IpcSnapshotReceived(Box::new(unplugged_snap)));

        let opts_offline = model.monitor_options();
        assert_eq!(opts_offline.len(), 3); // Auto + eDP-1 + DP-2 (offline)
        assert_eq!(opts_offline[2].display_id.as_deref(), Some("DP-2"));
        assert!(opts_offline[2].selected);
        assert!(opts_offline[2].offline);
        let notice = model.offline_output_notice().expect("offline notice shown");
        assert!(notice.contains("DP-2"));
        assert!(notice.contains("eDP-1"));

        // 4. Selecting Auto clears displayId and removes the offline entry & warning
        let auto_fx = model.update(PanelMessage::SelectOutputAffinity(None));
        assert_eq!(model.snapshot.settings.display_id, None);
        assert_eq!(
            auto_fx,
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::SetOutputAffinity { display_id: None }
            ))]
        );
        assert!(model.offline_output_notice().is_none());
        assert_eq!(model.monitor_options().len(), 2);

        assert_eq!(format_output_scale(1.0), "1x");
        assert_eq!(format_output_scale(1.5), "1.5x");
        assert_eq!(format_output_scale(1.25), "1.25x");
        assert_eq!(format_output_scale(2.6667), "2.67x");
    }

    #[test]
    fn niri_compositor_awareness_controls_toggle_overview_parse_comma_newline_app_ids_and_preserve_drafts(
    ) {
        let mut snap = DaemonSnapshot {
            compositor_awareness_active: true,
            ..Default::default()
        };
        snap.settings
            .set_niri_hide_app_ids(vec!["foot".to_string()]);

        let mut model = PanelModel::from_snapshot(snap);
        assert!(model.is_compositor_awareness_active());
        assert!(model.snapshot.settings.hide_on_niri_overview());
        assert_eq!(model.niri_hide_app_ids_input, "foot");

        // 1. Toggle Hide in Niri Overview -> emits SetNiriAwarenessConfig preserving saved hide_app_ids
        let ov_fx = model.update(PanelMessage::ToggleHideOnNiriOverview(false));
        assert!(!model.snapshot.settings.hide_on_niri_overview());
        assert_eq!(
            ov_fx,
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::SetNiriAwarenessConfig {
                    hide_on_overview: false,
                    hide_app_ids: vec!["foot".to_string()],
                }
            ))]
        );

        // 2. Typing comma- and newline-separated draft survives unrelated IpcSnapshotReceived updates
        let _ = model.update(PanelMessage::NiriHideAppIdsInputChanged(
            "  mpv, Steam_App_730\nOBS\r\nmpv  ".to_string(),
        ));
        let mut ping_snap = model.snapshot.clone();
        ping_snap.visit.rtt_ms = Some(18);
        let _ = model.update(PanelMessage::IpcSnapshotReceived(Box::new(ping_snap)));
        assert!(model.niri_hide_app_ids_input.contains("Steam_App_730"));

        // 3. Submitting normalizes, deduplicates case-insensitively, formats input, and sends IPC command
        let submit_fx = model.update(PanelMessage::SubmitNiriHideAppIds);
        assert_eq!(model.niri_hide_app_ids_input, "mpv, Steam_App_730, OBS");
        assert_eq!(
            model.snapshot.settings.niri_hide_app_ids(),
            vec!["mpv", "Steam_App_730", "OBS"]
        );
        assert_eq!(
            submit_fx,
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::SetNiriAwarenessConfig {
                    hide_on_overview: false,
                    hide_app_ids: vec![
                        "mpv".to_string(),
                        "Steam_App_730".to_string(),
                        "OBS".to_string(),
                    ],
                }
            ))]
        );
    }

    #[test]
    fn panel_parity_wires_hover_fade_purr_autostart_expressions_nick_props_all_dock_modes_and_inline_chat(
    ) {
        let snap = DaemonSnapshot {
            visit: VisitStatusSummary {
                my_uid: "KC-7K9M3P2".to_string(),
                my_nick: "小黑".to_string(),
                connection: VisitConnectionState::Online,
                phase: VisitSessionPhase::Visiting,
                active_guest_uid: Some("KC-9P4Q2W8".to_string()),
                active_guest_nick: Some("糯米".to_string()),
                ..Default::default()
            },
            ..Default::default()
        };
        let mut model = PanelModel::from_snapshot(snap);
        assert_eq!(model.visit_nick_input, "小黑");
        assert_eq!(PANEL_DOCK_MODES.len(), 7);
        assert_eq!(PANEL_COMPANION_PROPS.len(), 6);
        assert_eq!(PANEL_EXPRESSIONS.len(), 8);

        // 1. hoverFadeMode toggle
        let hf_fx = model.update(PanelMessage::ToggleHoverFadeMode(true));
        assert!(model.snapshot.settings.hover_fade_enabled());
        assert_eq!(
            hf_fx,
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::SetHoverFadeMode { enabled: true }
            ))]
        );

        // 2. idle_purr_enabled toggle
        let purr_fx = model.update(PanelMessage::ToggleIdlePurr(true));
        assert!(model.snapshot.settings.idle_purr_enabled);
        assert_eq!(
            purr_fx,
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::SetSoundConfig {
                    sound_enabled: true,
                    typing_sound_enabled: false,
                    idle_purr_enabled: true,
                    sound_muted: false,
                    sound_volume: 1.0,
                }
            ))]
        );

        // 3. autostart toggle
        let auto_fx = model.update(PanelMessage::ToggleAutostart(true));
        assert!(model.snapshot.settings.autostart_enabled());
        assert_eq!(
            auto_fx,
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::SetAutostart { enabled: true }
            ))]
        );

        // 4. Quick facial expression buttons
        for expr in PANEL_EXPRESSIONS {
            let fx = model.update(PanelMessage::SelectExpression(expr));
            assert_eq!(model.snapshot.active_expression, expr);
            assert_eq!(
                fx,
                vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                    PanelCommand::SetExpression { expression: expr }
                ))]
            );
        }

        // 5. Visit nickname editor (trims, bounds to 16 chars, ignores blank, preserves typing on snapshot)
        let _ = model.update(PanelMessage::VisitNickInputChanged("   ".to_string()));
        assert!(model.update(PanelMessage::SubmitVisitNick).is_empty());
        assert_eq!(model.visit_nick_input, "小黑");

        let _ = model.update(PanelMessage::VisitNickInputChanged(
            "  糯米小团子一二三四五六七八九十甲乙丙  ".to_string(),
        ));
        let nick_fx = model.update(PanelMessage::SubmitVisitNick);
        assert_eq!(model.visit_nick_input.chars().count(), 16);
        assert_eq!(model.snapshot.visit.my_nick, model.visit_nick_input);
        assert_eq!(
            nick_fx,
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::VisitUpdateNick {
                    nick: model.visit_nick_input.clone(),
                }
            ))]
        );

        // In-progress nickname edit survives unrelated snapshot pushes, updates when server nick changes
        let _ = model.update(PanelMessage::VisitNickInputChanged("正在改名".to_string()));
        let same_nick_snap = model.snapshot.clone();
        let _ = model.update(PanelMessage::IpcSnapshotReceived(Box::new(same_nick_snap)));
        assert_eq!(model.visit_nick_input, "正在改名");

        let mut moderated_snap = model.snapshot.clone();
        moderated_snap.visit.my_nick = "小黑喵".to_string();
        let _ = model.update(PanelMessage::IpcSnapshotReceived(Box::new(moderated_snap)));
        assert_eq!(model.visit_nick_input, "小黑喵");

        // 6. Companion prop picker across all 6 props
        for prop in PANEL_COMPANION_PROPS {
            if model.snapshot.visit.my_prop == prop {
                continue;
            }
            let prop_fx = model.update(PanelMessage::SelectCompanionProp(prop));
            assert_eq!(model.snapshot.visit.my_prop, prop);
            assert_eq!(
                prop_fx,
                vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                    PanelCommand::VisitSetProp { prop }
                ))]
            );
        }

        // 7. All 7 GuestDockMode options (Beside, Free, Stack, StackHostTop, CoType, EdgeLeft, EdgeRight)
        for mode in PANEL_DOCK_MODES {
            if model.snapshot.visit.dock_mode == mode {
                continue;
            }
            let dock_fx = model.update(PanelMessage::SelectDockMode(mode));
            assert_eq!(model.snapshot.visit.dock_mode, mode);
            assert_eq!(
                dock_fx,
                vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                    PanelCommand::VisitSetDockMode { mode }
                ))]
            );
        }

        // 8. Inline-chat discoverability actions for both host pet and visiting guest surface
        assert_eq!(
            model.update(PanelMessage::OpenInlineChat { guest: false }),
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::OpenInlineChat { guest: false }
            ))]
        );
        assert_eq!(
            model.update(PanelMessage::OpenInlineChat { guest: true }),
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::OpenInlineChat { guest: true }
            ))]
        );

        // 9. Keyboard orientation ("cat" / "viewer") and tail-key mode ("smart" / "edge" / "off")
        assert_eq!(
            model.snapshot.settings.keyboard_orientation_mode(),
            KeyboardOrientation::Cat
        );
        assert!(model
            .update(PanelMessage::SelectKeyboardOrientation(
                KeyboardOrientation::Cat
            ))
            .is_empty());
        assert_eq!(
            model.update(PanelMessage::SelectKeyboardOrientation(
                KeyboardOrientation::Viewer
            )),
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::SetKeyboardOrientation {
                    orientation: KeyboardOrientation::Viewer
                }
            ))]
        );
        assert_eq!(model.snapshot.settings.keyboard_orientation, "viewer");

        model
            .snapshot
            .settings
            .set_tail_key_ids(vec!["tab".to_string(), "caps".to_string()]);
        for mode in [TailKeyMode::Edge, TailKeyMode::Off, TailKeyMode::Smart] {
            assert_eq!(
                model.update(PanelMessage::SelectTailKeyMode(mode)),
                vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                    PanelCommand::SetTailKeyMode { mode }
                ))]
            );
            assert_eq!(model.snapshot.settings.tail_key_mode(), mode);
        }
        assert_eq!(
            model.snapshot.settings.tail_key_ids(),
            vec!["tab", "caps"],
            "switching tailKeyMode must preserve custom tailKeyIds in ProfileSettings.extra"
        );

        // 10. Live 2D <-> 3D RenderMode switcher & fallback status banner
        assert_eq!(model.snapshot.settings.render_mode_enum(), RenderMode::TwoD);
        assert!(model
            .update(PanelMessage::SelectRenderMode(RenderMode::TwoD))
            .is_empty());
        assert_eq!(
            model.update(PanelMessage::SelectRenderMode(RenderMode::ThreeD)),
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::SetRenderMode {
                    mode: RenderMode::ThreeD
                }
            ))]
        );
        assert_eq!(model.snapshot.settings.render_mode, "3d");
        assert_eq!(model.snapshot.active_render_mode, RenderMode::ThreeD);

        // Simulate daemon broadcasting 2D fallback notice when dlopen / EGL fails
        let mut fb_snap = model.snapshot.clone();
        fb_snap.active_render_mode = RenderMode::TwoD;
        fb_snap.render_fallback_notice =
            Some("libEGL.so.1 unavailable; using 2D fallback".to_string());
        let _ = model.update(PanelMessage::IpcSnapshotReceived(Box::new(fb_snap)));
        assert!(model.settings_status_banners().iter().any(|b| b.kind
            == StatusBannerKind::RenderFallback
            && b.detail.contains("libEGL.so.1")));

        // Switching back to 2D clears the fallback notice
        assert_eq!(
            model.update(PanelMessage::SelectRenderMode(RenderMode::TwoD)),
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::SetRenderMode {
                    mode: RenderMode::TwoD
                }
            ))]
        );
        assert_eq!(model.snapshot.settings.render_mode, "2d");
        assert_eq!(model.snapshot.render_fallback_notice, None);
    }

    #[test]
    fn wardrobe_tab_controls_equip_headset_colors_transforms_reset_and_2d_notice() {
        use kurocat_core::wardrobe::WardrobeTransform;

        let mut model = PanelModel::default();
        assert!(model.should_show_wardrobe_2d_notice());

        // Switch to Wardrobe tab
        assert!(model
            .update(PanelMessage::SelectTab(PanelTab::Wardrobe))
            .is_empty());
        assert_eq!(model.active_tab, PanelTab::Wardrobe);
        assert_eq!(model.active_wardrobe_slot, WardrobeSlot::HeadTop);

        // Switching to 3D clears the 2D mode notice unless EGL falls back
        let _ = model.update(PanelMessage::SelectRenderMode(RenderMode::ThreeD));
        assert!(!model.should_show_wardrobe_2d_notice());
        let mut fb = model.snapshot.clone();
        fb.active_render_mode = RenderMode::TwoD;
        fb.render_fallback_notice = Some("EGL unavailable".to_string());
        let _ = model.update(PanelMessage::IpcSnapshotReceived(Box::new(fb)));
        assert!(model.should_show_wardrobe_2d_notice());

        // 1. Toggle Headset
        assert_eq!(
            model.update(PanelMessage::ToggleWardrobeHeadset(true)),
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::SetWardrobeHeadset { enabled: true }
            ))]
        );
        assert!(model.snapshot.wardrobe.headset_enabled());
        // Idempotent no-op when unchanged
        assert!(model
            .update(PanelMessage::ToggleWardrobeHeadset(true))
            .is_empty());

        // 2. Equip built-in hat on `headTop`
        assert_eq!(
            model.update(PanelMessage::EquipWardrobeAccessory {
                slot: WardrobeSlot::HeadTop,
                item_id: Some("witch-hat".to_string()),
            }),
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::EquipWardrobeSlot {
                    slot: WardrobeSlot::HeadTop,
                    item_id: Some("witch-hat".to_string()),
                }
            ))]
        );
        assert_eq!(
            model.snapshot.wardrobe.equipped_slot(WardrobeSlot::HeadTop),
            Some("witch-hat")
        );

        // 3. Apply color preset swatch (and ignore invalid hex)
        assert!(model
            .update(PanelMessage::SelectWardrobeColor {
                slot: WardrobeSlot::HeadTop,
                color: "bad-hex".to_string(),
                accent: None,
            })
            .is_empty());
        assert_eq!(
            model.update(PanelMessage::SelectWardrobeColor {
                slot: WardrobeSlot::HeadTop,
                color: "#E87EA1".to_string(),
                accent: Some("#FFF0C2".to_string()),
            }),
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::SetWardrobeSlotColor {
                    slot: WardrobeSlot::HeadTop,
                    color: "#e87ea1".to_string(),
                    accent: Some("#fff0c2".to_string()),
                }
            ))]
        );

        // 4. Adjust X / Y / Scale sliders (clamped safely)
        assert_eq!(
            model.update(PanelMessage::WardrobeOffsetXChanged(0.25)),
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::SetWardrobeTransform {
                    slot: WardrobeSlot::HeadTop,
                    transform: WardrobeTransform::new(0.25, 0.0, 1.0),
                }
            ))]
        );
        assert_eq!(
            model.update(PanelMessage::WardrobeOffsetYChanged(-0.15)),
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::SetWardrobeTransform {
                    slot: WardrobeSlot::HeadTop,
                    transform: WardrobeTransform::new(0.25, -0.15, 1.0),
                }
            ))]
        );
        assert_eq!(
            model.update(PanelMessage::WardrobeScaleChanged(2.40)),
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::SetWardrobeTransform {
                    slot: WardrobeSlot::HeadTop,
                    transform: WardrobeTransform::new(0.25, -0.15, 1.8),
                }
            ))]
        );

        // 5. Reset slot restores default color & transform while keeping `witch-hat` equipped
        assert_eq!(
            model.update(PanelMessage::ResetWardrobeSlot(WardrobeSlot::HeadTop)),
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::ResetWardrobeSlot {
                    slot: WardrobeSlot::HeadTop
                }
            ))]
        );
        assert_eq!(
            model.snapshot.wardrobe.equipped_slot(WardrobeSlot::HeadTop),
            Some("witch-hat")
        );
        assert_eq!(
            model
                .snapshot
                .wardrobe
                .slot_transform(WardrobeSlot::HeadTop),
            WardrobeTransform::default()
        );
        assert_eq!(
            model.snapshot.wardrobe.slot_color(WardrobeSlot::HeadTop),
            None
        );

        // 6. Unequip slot
        assert_eq!(
            model.update(PanelMessage::EquipWardrobeAccessory {
                slot: WardrobeSlot::HeadTop,
                item_id: None,
            }),
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::EquipWardrobeSlot {
                    slot: WardrobeSlot::HeadTop,
                    item_id: None,
                }
            ))]
        );
        assert_eq!(
            model.snapshot.wardrobe.equipped_slot(WardrobeSlot::HeadTop),
            None
        );
    }

    #[test]
    fn wardrobe_glb_path_input_and_file_dropped_validate_extension_and_manage_imported_items() {
        use kurocat_core::wardrobe::WardrobeImportedAccessory;

        let mut model = PanelModel::default();
        assert_eq!(model.active_tab, PanelTab::Settings);
        assert_eq!(model.active_wardrobe_slot, WardrobeSlot::HeadTop);

        // 1. Blank and unsupported (e.g. .svg) path submissions fail locally with clear validation error
        assert!(model
            .update(PanelMessage::SubmitWardrobeGlbImport)
            .is_empty());
        assert!(model.wardrobe_glb_error.is_some());

        let _ = model.update(PanelMessage::WardrobeGlbPathInputChanged(
            "/tmp/not_supported.svg".to_string(),
        ));
        assert!(model.wardrobe_glb_error.is_none());
        assert!(model
            .update(PanelMessage::SubmitWardrobeGlbImport)
            .is_empty());
        assert!(model
            .wardrobe_glb_error
            .as_deref()
            .is_some_and(|e| e.contains(".glb") && e.contains(".png")));

        // 2. Valid `file://` quoted .glb path normalizes and dispatches ImportWardrobeGlb for active slot
        let _ = model.update(PanelMessage::SelectWardrobeSlot(WardrobeSlot::Face));
        let _ = model.update(PanelMessage::WardrobeGlbPathInputChanged(
            " 'file:///tmp/Cyber%20Shades.GLB' ".to_string(),
        ));
        let import_fx = model.update(PanelMessage::SubmitWardrobeGlbImport);
        assert_eq!(
            import_fx,
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::ImportWardrobeGlb {
                    path: "/tmp/Cyber Shades.GLB".to_string(),
                    slot: WardrobeSlot::Face,
                    name: None,
                }
            ))]
        );
        assert!(model.wardrobe_glb_path_input.is_empty());
        assert!(model.wardrobe_glb_error.is_none());

        // 2b. Valid `.png` / `.webp` / `.jpg` paths route cleanly to ImportWardrobeSticker!
        for (raw_sticker, expected_sticker) in [
            (" 'file:///tmp/Cute%20Star.PNG' ", "/tmp/Cute Star.PNG"),
            ("/tmp/blush.webp", "/tmp/blush.webp"),
            ("/tmp/ribbon.jpeg", "/tmp/ribbon.jpeg"),
        ] {
            let _ = model.update(PanelMessage::WardrobeGlbPathInputChanged(
                raw_sticker.to_string(),
            ));
            let sticker_fx = model.update(PanelMessage::SubmitWardrobeGlbImport);
            assert_eq!(
                sticker_fx,
                vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                    PanelCommand::ImportWardrobeSticker {
                        path: expected_sticker.to_string(),
                        slot: WardrobeSlot::Face,
                        name: None,
                    }
                ))]
            );
            assert!(model.wardrobe_glb_path_input.is_empty());
            assert!(model.wardrobe_glb_error.is_none());
        }

        // 3. Native `iced` window::Event::FileHovered / FilesHoveredLeft / FileDropped:
        //    Dropping from Settings tab auto-switches to Wardrobe tab, rejects non-.glb, and accepts .glb!
        let _ = model.update(PanelMessage::SelectTab(PanelTab::Settings));
        let _ = model.update(PanelMessage::WindowFileHovered(PathBuf::from("/tmp/a.glb")));
        assert!(model.wardrobe_file_hovered);
        let _ = model.update(PanelMessage::WindowFilesHoveredLeft);
        assert!(!model.wardrobe_file_hovered);

        assert!(model
            .update(PanelMessage::WindowFileDropped(PathBuf::from(
                "/tmp/avatar.gltf"
            )))
            .is_empty());
        assert_eq!(model.active_tab, PanelTab::Wardrobe);
        assert!(model
            .wardrobe_glb_error
            .as_deref()
            .is_some_and(|e| e.contains("avatar.gltf")));

        let _ = model.update(PanelMessage::SelectWardrobeSlot(WardrobeSlot::Neck));
        let drop_fx = model.update(PanelMessage::WindowFileDropped(PathBuf::from(
            "/tmp/gold_bell.glb",
        )));
        assert!(model.wardrobe_glb_error.is_none());
        assert_eq!(
            drop_fx,
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::ImportWardrobeGlb {
                    path: "/tmp/gold_bell.glb".to_string(),
                    slot: WardrobeSlot::Neck,
                    name: None,
                }
            ))]
        );

        let drop_sticker_fx = model.update(PanelMessage::WindowFileDropped(PathBuf::from(
            "/tmp/clover_sticker.webp",
        )));
        assert!(model.wardrobe_glb_error.is_none());
        assert_eq!(
            drop_sticker_fx,
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::ImportWardrobeSticker {
                    path: "/tmp/clover_sticker.webp".to_string(),
                    slot: WardrobeSlot::Neck,
                    name: None,
                }
            ))]
        );

        // 4. Receiving imported accessory snapshot + equip / unequip / remove flow
        let mut snap = model.snapshot.clone();
        let imported = WardrobeImportedAccessory {
            id: "acc-3d-neck-community:glb-bell-1234abcd".to_string(),
            source_skin_id: None,
            dimension: Some("3d".to_string()),
            slot: "neck".to_string(),
            accessory_id: "community:glb-bell-1234abcd".to_string(),
            name: "金铃铛".to_string(),
            short_code: None,
            community_mode: Some("glb_3d".to_string()),
            has_community_spec: true,
            color: None,
            accent: None,
            transform: None,
            has_custom_image: false,
            image_hash: None,
            imported_at: 1735200000,
            extra: serde_json::Map::new(),
        };
        snap.wardrobe.imported_accessories.push(imported.clone());
        snap.wardrobe
            .equip_slot(WardrobeSlot::Neck, Some(imported.accessory_id.clone()));
        snap.wardrobe_notice = Some("已导入并佩戴：金铃铛".to_string());
        let _ = model.update(PanelMessage::IpcSnapshotReceived(Box::new(snap)));
        assert_eq!(
            model.snapshot.wardrobe.equipped_slot(WardrobeSlot::Neck),
            Some("community:glb-bell-1234abcd")
        );

        let rm_fx = model.update(PanelMessage::RemoveWardrobeImportedAccessory(
            imported.id.clone(),
        ));
        assert_eq!(
            rm_fx,
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::RemoveWardrobeAccessory {
                    item_id: imported.id,
                }
            ))]
        );
        assert!(model.snapshot.wardrobe.imported_accessories.is_empty());
        assert_eq!(
            model.snapshot.wardrobe.equipped_slot(WardrobeSlot::Neck),
            None
        );
    }

    #[test]
    fn initial_tab_deep_linking_and_live_ipc_focus_tab_switch_active_tab_cleanly() {
        let snap = DaemonSnapshot::default();

        // 1. Default launch opens Settings
        let default_model = PanelModel::from_snapshot(snap.clone()).with_initial_tab(None);
        assert_eq!(default_model.active_tab, PanelTab::Settings);

        // 2. `--tab` startup targeting opens directly on requested tab
        for (target, expected_tab) in [
            (PanelTabTarget::Settings, PanelTab::Settings),
            (PanelTabTarget::Wardrobe, PanelTab::Wardrobe),
            (PanelTabTarget::Visit, PanelTab::Visit),
        ] {
            let booted = PanelModel::from_snapshot(snap.clone()).with_initial_tab(Some(target));
            assert_eq!(booted.active_tab, expected_tab);
            assert_eq!(PanelTabTarget::from(booted.active_tab), target);
        }

        // 3. Live `IpcFocusTabReceived` switches active tab and clears transient uid_copied_feedback
        let mut live = PanelModel::from_snapshot(snap);
        live.uid_copied_feedback = true;
        assert!(live
            .update(PanelMessage::IpcFocusTabReceived(PanelTabTarget::Wardrobe))
            .is_empty());
        assert_eq!(live.active_tab, PanelTab::Wardrobe);
        assert!(!live.uid_copied_feedback);

        assert!(live
            .update(PanelMessage::IpcFocusTabReceived(PanelTabTarget::Visit))
            .is_empty());
        assert_eq!(live.active_tab, PanelTab::Visit);

        assert!(live
            .update(PanelMessage::IpcFocusTabReceived(PanelTabTarget::Settings))
            .is_empty());
        assert_eq!(live.active_tab, PanelTab::Settings);
    }

    #[test]
    fn wardrobe_tab_selects_all_12_official_builtins_including_fish_clip_and_heart_blush_plus_headset(
    ) {
        use crate::ui::render_panel;
        use kurocat_core::{builtin_accessories_for_slot, BUILTIN_ACCESSORIES};

        assert_eq!(BUILTIN_ACCESSORIES.len(), 12);
        let mut model = PanelModel::from_snapshot(DaemonSnapshot::default())
            .with_initial_tab(Some(PanelTabTarget::Wardrobe));
        assert_eq!(model.active_tab, PanelTab::Wardrobe);
        // Fresh default profile remains in 2D mode
        assert_eq!(model.snapshot.settings.render_mode, "2d");
        assert!(model.should_show_wardrobe_2d_notice());

        for slot in WardrobeSlot::ALL {
            assert!(model
                .update(PanelMessage::SelectWardrobeSlot(slot))
                .is_empty());
            let items = builtin_accessories_for_slot(slot);
            assert!(!items.is_empty());
            for item in items {
                let fx = model.update(PanelMessage::EquipWardrobeAccessory {
                    slot,
                    item_id: Some(item.id.to_string()),
                });
                assert_eq!(
                    fx,
                    vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                        PanelCommand::EquipWardrobeSlot {
                            slot,
                            item_id: Some(item.id.to_string()),
                        }
                    ))]
                );
                assert_eq!(model.snapshot.wardrobe.equipped_slot(slot), Some(item.id));
                // Exercise full widget tree build on every equipped built-in item
                let _ = render_panel(&model);
            }
        }

        // Explicitly verify fish-clip (`headTop`), heart-blush (`face`), red-bowtie (`neck`) + headset together
        let _ = model.update(PanelMessage::EquipWardrobeAccessory {
            slot: WardrobeSlot::HeadTop,
            item_id: Some("fish-clip".to_string()),
        });
        let _ = model.update(PanelMessage::EquipWardrobeAccessory {
            slot: WardrobeSlot::Face,
            item_id: Some("heart-blush".to_string()),
        });
        let _ = model.update(PanelMessage::EquipWardrobeAccessory {
            slot: WardrobeSlot::Neck,
            item_id: Some("red-bowtie".to_string()),
        });
        let _ = model.update(PanelMessage::ToggleWardrobeHeadset(true));
        assert_eq!(
            model.snapshot.wardrobe.equipped_slot(WardrobeSlot::HeadTop),
            Some("fish-clip")
        );
        assert_eq!(
            model.snapshot.wardrobe.equipped_slot(WardrobeSlot::Face),
            Some("heart-blush")
        );
        assert_eq!(
            model.snapshot.wardrobe.equipped_slot(WardrobeSlot::Neck),
            Some("red-bowtie")
        );
        assert!(model.snapshot.wardrobe.headset_enabled());
        let _ = render_panel(&model);
    }

    #[test]
    fn settings_tab_toggles_3d_plush_fur_shells_and_preserves_unknown_profile_fields() {
        use crate::ui::render_panel;
        use serde_json::json;

        let mut snap = DaemonSnapshot::default();
        snap.settings
            .extra
            .insert("futureDesktopFlag".to_string(), json!("keep-me"));
        assert!(snap.settings.plush_fur_3d_enabled());

        let mut model = PanelModel::from_snapshot(snap);
        let _ = render_panel(&model);

        let fx_off = model.update(PanelMessage::TogglePlushFur3d(false));
        assert_eq!(
            fx_off,
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::SetPlushFur3d { enabled: false }
            ))]
        );
        assert!(!model.snapshot.settings.plush_fur_3d_enabled());
        assert_eq!(
            model.snapshot.settings.extra.get("futureDesktopFlag"),
            Some(&json!("keep-me"))
        );
        // Idempotent duplicate toggle emits zero redundant IPC traffic
        assert!(model
            .update(PanelMessage::TogglePlushFur3d(false))
            .is_empty());

        let _ = render_panel(&model);

        let fx_on = model.update(PanelMessage::TogglePlushFur3d(true));
        assert_eq!(
            fx_on,
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::SetPlushFur3d { enabled: true }
            ))]
        );
        assert!(model.snapshot.settings.plush_fur_3d_enabled());
        assert_eq!(
            model.snapshot.settings.extra.get("futureDesktopFlag"),
            Some(&json!("keep-me"))
        );
    }

    #[test]
    fn generalized_compositor_awareness_ui_status_covers_niri_foreign_toplevel_and_kwin_gnome_modes(
    ) {
        use crate::ui::render_panel;

        // 1. NiriIpc mode: enables Overview toggle + app_id editor
        let mut niri_snap = DaemonSnapshot {
            compositor_awareness_active: true,
            compositor_awareness_backend: CompositorAwarenessBackend::NiriIpc,
            ..Default::default()
        };
        niri_snap
            .settings
            .set_niri_hide_app_ids(vec!["mpv".to_string(), "obs".to_string()]);
        let niri_model = PanelModel::from_snapshot(niri_snap);
        let niri_ui = niri_model.compositor_awareness_ui_status(false);
        assert_eq!(niri_ui.backend, CompositorAwarenessBackend::NiriIpc);
        assert_eq!(niri_ui.heading, "合成器自动避让 · Compositor Awareness");
        assert!(niri_ui.status_badge.contains("Niri"));
        assert!(niri_ui.show_niri_overview_toggle);
        assert!(!niri_ui.show_niri_only_overview_note);
        assert!(niri_ui.app_id_editor_enabled);
        let _ = render_panel(&niri_model);

        // 2. ForeignToplevel mode (Hyprland / Sway / River / LabWC): hides Niri Overview toggle,
        //    notes Overview is Niri-only, and keeps `niriHideAppIds` input active & editable!
        let mut ft_snap = niri_model.snapshot.clone();
        ft_snap.compositor_awareness_backend = CompositorAwarenessBackend::ForeignToplevel;
        let mut ft_model = PanelModel::from_snapshot(ft_snap);
        let ft_ui = ft_model.compositor_awareness_ui_status(false);
        assert_eq!(ft_ui.backend, CompositorAwarenessBackend::ForeignToplevel);
        assert!(ft_ui.status_badge.contains("Foreign-Toplevel"));
        assert!(!ft_ui.show_niri_overview_toggle);
        assert!(ft_ui.show_niri_only_overview_note);
        assert!(ft_ui.app_id_editor_enabled);
        assert!(ft_ui.capability_summary.contains("Hyprland"));

        let _ = ft_model.update(PanelMessage::NiriHideAppIdsInputChanged(
            "mpv, steam_app_730".to_string(),
        ));
        let ft_apply_fx = ft_model.update(PanelMessage::SubmitNiriHideAppIds);
        assert_eq!(
            ft_apply_fx,
            vec![PanelEffect::SendIpc(PanelToDaemon::Command(
                PanelCommand::SetNiriAwarenessConfig {
                    hide_on_overview: true,
                    hide_app_ids: vec!["mpv".to_string(), "steam_app_730".to_string()],
                }
            ))]
        );
        let _ = render_panel(&ft_model);

        // 3. None mode on KDE Plasma 6 (`OverlaySurface`): reports standard Layer::Top yield
        //    and preserves saved `niriHideAppIds` losslessly across unrelated settings updates!
        let mut kwin_snap = ft_model.snapshot.clone();
        kwin_snap.compositor_awareness_active = false;
        kwin_snap.compositor_awareness_backend = CompositorAwarenessBackend::None;
        kwin_snap.overlay_mode = OverlayMode::OverlaySurface;
        let mut kwin_model = PanelModel::from_snapshot(kwin_snap);
        assert!(!kwin_model.is_compositor_awareness_active());
        let kwin_ui = kwin_model.compositor_awareness_ui_status(false);
        assert_eq!(kwin_ui.backend, CompositorAwarenessBackend::None);
        assert!(kwin_ui.status_badge.contains("Layer::Top"));
        assert!(!kwin_ui.show_niri_overview_toggle);
        assert!(!kwin_ui.app_id_editor_enabled);
        let _ = kwin_model.update(PanelMessage::ToggleYieldOnFullscreen(true));
        assert_eq!(
            kwin_model.snapshot.settings.niri_hide_app_ids(),
            vec!["mpv", "steam_app_730"],
            "standard KWin mode must preserve saved niriHideAppIds losslessly"
        );
        let _ = render_panel(&kwin_model);

        // 4. None mode on GNOME (`GracefulFallback`): reports Graceful Fallback status cleanly
        let mut gnome_snap = kwin_model.snapshot.clone();
        gnome_snap.overlay_mode = OverlayMode::GracefulFallback;
        let gnome_model = PanelModel::from_snapshot(gnome_snap);
        let gnome_ui = gnome_model.compositor_awareness_ui_status(false);
        assert_eq!(gnome_ui.backend, CompositorAwarenessBackend::None);
        assert!(gnome_ui.status_badge.contains("Graceful Fallback"));
        assert_eq!(
            gnome_model.snapshot.settings.niri_hide_app_ids(),
            vec!["mpv", "steam_app_730"]
        );
        let _ = render_panel(&gnome_model);
    }

    #[test]
    fn rapid_30_step_slider_drags_ignore_lagging_snapshots_and_emit_flush_on_release() {
        let mut init = DaemonSnapshot::default();
        init.settings.scale = 0.60;
        init.settings.opacity = 0.40;
        init.settings.sound_volume = 0.20;
        init.wardrobe
            .equip_slot(WardrobeSlot::HeadTop, Some("witch-hat".to_string()));

        let mut model = PanelModel::from_snapshot(init.clone());

        // 1. Scale 30-step drag (0.60 -> 1.18) with lagging snapshots interleaved every step
        for step in 0_u32..30 {
            let target = 0.60_f32 + (step as f32) * 0.02;
            let _ = model.update(PanelMessage::ScaleChanged(target));
            assert_eq!(model.active_slider_drag, Some(ActiveSliderDrag::Scale));
            let expected = f64::from((target * 100.0).round() / 100.0);
            assert!((model.snapshot.settings.scale - expected).abs() < 1e-6);

            // Inject lagging snapshot trailing 5 steps behind while simultaneously updating an
            // unrelated field (Visit rtt_ms) — rtt_ms MUST update while scale MUST NOT roll back!
            let lagged_step = step.saturating_sub(5);
            let mut stale = init.clone();
            stale.settings.scale = f64::from(0.60_f32 + (lagged_step as f32) * 0.02);
            stale.visit.rtt_ms = Some(10 + step);
            let _ = model.update(PanelMessage::IpcSnapshotReceived(Box::new(stale)));

            assert!(
                (model.snapshot.settings.scale - expected).abs() < 1e-6,
                "Scale rolled back at step {step}: expected {expected}, got {}",
                model.snapshot.settings.scale
            );
            assert_eq!(model.snapshot.visit.rtt_ms, Some(10 + step));
        }

        // Release slider -> clears active_slider_drag and emits FlushPendingSaves
        let rel_fx = model.update(PanelMessage::ScaleReleased);
        assert_eq!(model.active_slider_drag, None);
        assert_eq!(
            rel_fx,
            vec![PanelEffect::SendIpc(PanelToDaemon::FlushPendingSaves)]
        );

        // In-flight pre-release snapshot arriving right after release still cannot roll 1.18 back!
        let mut inflight_stale = init.clone();
        inflight_stale.settings.scale = 1.04;
        let _ = model.update(PanelMessage::IpcSnapshotReceived(Box::new(inflight_stale)));
        assert!((model.snapshot.settings.scale - 1.18).abs() < 1e-6);

        // Once daemon echoes the confirmed 1.18 snapshot, subsequent external updates apply normally
        let mut confirmed = init.clone();
        confirmed.settings.scale = 1.18;
        let _ = model.update(PanelMessage::IpcSnapshotReceived(Box::new(confirmed)));

        let mut external = init.clone();
        external.settings.scale = 0.90;
        let _ = model.update(PanelMessage::IpcSnapshotReceived(Box::new(external)));
        assert!((model.snapshot.settings.scale - 0.90).abs() < 1e-6);

        // 2. Opacity, SoundVolume, and WardrobeTransform drags + releases also guard & flush cleanly
        let _ = model.update(PanelMessage::OpacityChanged(0.85));
        assert_eq!(model.active_slider_drag, Some(ActiveSliderDrag::Opacity));
        let mut stale_op = model.snapshot.clone();
        stale_op.settings.opacity = 0.40;
        let _ = model.update(PanelMessage::IpcSnapshotReceived(Box::new(stale_op)));
        assert!((model.snapshot.settings.opacity - 0.85).abs() < 1e-6);
        assert_eq!(
            model.update(PanelMessage::OpacityReleased),
            vec![PanelEffect::SendIpc(PanelToDaemon::FlushPendingSaves)]
        );

        let _ = model.update(PanelMessage::SoundVolumeChanged(0.72));
        assert_eq!(
            model.active_slider_drag,
            Some(ActiveSliderDrag::SoundVolume)
        );
        let mut stale_vol = model.snapshot.clone();
        stale_vol.settings.sound_volume = 0.20;
        let _ = model.update(PanelMessage::IpcSnapshotReceived(Box::new(stale_vol)));
        assert!((model.snapshot.settings.sound_volume - 0.72).abs() < 1e-6);
        assert_eq!(
            model.update(PanelMessage::SoundVolumeReleased),
            vec![PanelEffect::SendIpc(PanelToDaemon::FlushPendingSaves)]
        );

        let _ = model.update(PanelMessage::SelectTab(PanelTab::Wardrobe));
        let _ = model.update(PanelMessage::WardrobeOffsetXChanged(0.32));
        let _ = model.update(PanelMessage::WardrobeScaleChanged(1.45));
        assert_eq!(
            model.active_slider_drag,
            Some(ActiveSliderDrag::WardrobeTransform(WardrobeSlot::HeadTop))
        );
        let mut stale_wd = model.snapshot.clone();
        stale_wd
            .wardrobe
            .set_slot_transform(WardrobeSlot::HeadTop, WardrobeTransform::default());
        let _ = model.update(PanelMessage::IpcSnapshotReceived(Box::new(stale_wd)));
        let live_tf = model
            .snapshot
            .wardrobe
            .slot_transform(WardrobeSlot::HeadTop);
        assert!((live_tf.x - 0.32).abs() < 1e-5);
        assert!((live_tf.scale - 1.45).abs() < 1e-5);
        assert_eq!(
            model.update(PanelMessage::WardrobeTransformReleased),
            vec![PanelEffect::SendIpc(PanelToDaemon::FlushPendingSaves)]
        );
        assert_eq!(model.active_slider_drag, None);
    }
}
