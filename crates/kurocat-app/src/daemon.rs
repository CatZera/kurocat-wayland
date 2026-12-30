//! Resident daemon state coordinator (`DaemonCore`), `--panel` child process manager,
//! signal handling, and Wayland + Tokio + `evdev` + D-Bus + IPC runtime orchestration.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

use kurocat_core::ipc::{
    CompositorAwarenessBackend, ConnectedOutput, DaemonSnapshot, GrabCoordinateMode, OverlayMode,
    PanelCommand, PanelTabTarget, PendingFriendRequest, VisitConnectionState, VisitFriendSummary,
    VisitSessionPhase, VisitStatusSummary,
};
use kurocat_core::profile::{
    atomic_write_bytes, client_uid_path_in, default_autostart_desktop_path, default_profile_dir,
    generate_client_uid, is_valid_visit_uid, load_or_create_client_uid_in,
    load_settings_or_default_in, normalize_display_id, normalize_menu_height, normalize_menu_width,
    normalize_niri_hide_app_ids, normalize_opacity, normalize_scale, normalize_sound_volume,
    normalize_visit_uid, normalize_visit_uid_input, sanitize_autostart_exec_path,
    sanitize_cat_name_tag, save_settings_in, sync_xdg_autostart_at, NameTagMaterial,
    ProfileSettings, RenderMode, EXTRA_KEY_HIDE_ON_NIRI_OVERVIEW, EXTRA_KEY_NIRI_HIDE_APP_IDS,
    EXTRA_KEY_PLUSH_FUR_3D, EXTRA_KEY_TAIL_KEY_IDS, EXTRA_KEY_TAIL_KEY_MODE,
};
use kurocat_core::state::{CompanionProp, GuestDockMode, GuestPetState, PetState};
use kurocat_core::wardrobe::{
    import_glb_bytes_accessory, import_sticker_bytes_accessory, is_builtin_accessory_for_slot,
    load_wardrobe_state_or_default, normalize_hex_color, normalize_local_asset_path,
    normalize_local_glb_path, read_validated_local_glb_bytes, read_validated_local_sticker_bytes,
    remove_imported_accessory, save_wardrobe_state, AccessoryLoadout, WardrobeSlot, WardrobeState,
    HEADSET_SLOT_KEY,
};
use kurocat_core::{
    breed_palette, next_breed_id, CollarColor, ContextMenuAction, ContextMenuActivation,
    ContextMenuKeyOutcome, ContextMenuState, ContextMenuTarget, FpsPacingTier, PawSide,
    PetExpression,
};
use kurocat_input::{
    spawn_evdev_listener_with_callback, EvdevListenerConfig, GlobalInputEvent, InputAccessStatus,
};
use kurocat_panel::{default_socket_path, DoorPolicy, IpcError, PanelIpcServer, PanelToDaemon};
use kurocat_render::{
    layout_context_menu, GuestPetScene, HitZone, HybridPetRenderer, MainPetScene, PetRenderer,
    RenderScene, DEFAULT_LOGICAL_HEIGHT, DEFAULT_LOGICAL_WIDTH,
};
use kurocat_visit::{
    sanitize_friend_uids, EndpointPolicy, VisitAccessoryPayload, VisitCatAppearance,
    VisitClientConfig, VisitClientHandle, VisitCollarColor, VisitCommand, VisitDoorPolicy,
    VisitEvent, VisitHubMode, VisitIncomingKnock, VisitPetKind, VisitRenderDim, VisitWireProp,
    DEFAULT_VISIT_WS_URL,
};
use kurocat_wayland::{
    default_bottom_right_logical, scaled_logical_size, should_recover_origin,
    spawn_niri_awareness_from_env, CompositorAwarenessState, ShellCommand, ShellWaker, SurfaceId,
    WaylandError, WaylandEvent, WaylandShell, WaylandShellConfig, DEFAULT_BOTTOM_RIGHT_PADDING,
};
use serde_json::{json, Value};
use thiserror::Error;

use crate::audio::{AudioConfig, AudioEngine, SoundCue};
use crate::tray::{TrayAction, TrayController, TrayState};

/// Interval between polls of `EvdevListenerHandle::status()` to reflect live hotplug/ACL grants.
const INPUT_STATUS_SYNC_INTERVAL: Duration = Duration::from_secs(2);

/// Minimum cooldown (seconds) between outbound `v_key` typing frames during fast typing bursts.
const OUTBOUND_KEY_PULSE_COOLDOWN_SECS: f32 = 0.035;

/// Target opacity multiplier (~25%) while pointer hovers over an `Overlay Surface` with `hoverFadeMode` enabled.
pub const HOVER_FADE_OPACITY_MULTIPLIER: f32 = 0.25;

/// Exponential hover-fade smoothing rate (`1/s`).
const HOVER_FADE_RATE: f32 = 14.0;

/// Interval (seconds) between gentle procedural purr cues while the pet is dozing (`idlePurrEnabled`).
const DOZE_PURR_INTERVAL_SECS: f32 = 6.5;

/// Maximum animation `dt_secs` step per main-loop wakeup (`>= 0.25s` so 4 Hz `FpsPacingTier::Sleep`
/// runs at true 1.0x real-time while bounding lag spikes).
pub const MAX_MAIN_LOOP_DT_SECS: f32 = 0.30;

/// Compute the simulation `dt_secs` passed to [`DaemonCore::on_tick`] for a main-loop wakeup.
///
/// Active/Idle/Sleep animation steps clamp at [`MAX_MAIN_LOOP_DT_SECS`] (`0.30s`) so 250ms 4 Hz
/// sleep frames run at 1.0x real-time; `DeepSleepStatic` advances only non-rendering timers
/// (such as periodic dozing purr) up to `DOZE_PURR_INTERVAL_SECS`.
#[inline]
pub fn compute_tick_dt_secs(elapsed: Duration, pacing: FpsPacingTier) -> f32 {
    let raw = elapsed.as_secs_f32();
    if !raw.is_finite() || raw <= 0.0 {
        return 0.0;
    }
    if pacing == FpsPacingTier::DeepSleepStatic {
        raw.min(DOZE_PURR_INTERVAL_SECS)
    } else {
        raw.min(MAX_MAIN_LOOP_DT_SECS)
    }
}

/// `ProfileSettings.extra` keys storing local Visit metadata while preserving unknown fields.
pub const EXTRA_KEY_VISIT_NICK: &str = "visitNick";
pub const EXTRA_KEY_VISIT_FRIENDS: &str = "visitFriends";
pub const EXTRA_KEY_VISIT_DOCK_MODE: &str = "visitGuestDockMode";
pub const EXTRA_KEY_VISIT_PROP: &str = "visitGuestProp";
pub const EXTRA_KEY_VISIT_TOKEN: &str = "visitToken";

/// Top-level daemon startup or runtime error.
#[derive(Debug, Error)]
pub enum DaemonError {
    #[error("Wayland connection / protocol error: {0}")]
    Wayland(#[from] WaylandError),
    #[error("failed to bind panel IPC socket: {0}")]
    Ipc(#[from] IpcError),
    #[error("failed to initialize Tokio async runtime: {0}")]
    Runtime(#[from] io::Error),
}

/// Declarative side effects emitted by [`DaemonCore`] state transitions.
#[derive(Debug, Clone, PartialEq)]
pub enum DaemonEffect {
    Shell(Box<ShellCommand>),
    Visit(Box<VisitCommand>),
    PlaySound(SoundCue),
    SyncAudioConfig(AudioConfig),
    SyncAutostart(bool),
    SetPauseHotkey(String),
    SetExpressionHotkeys(bool),
    SetRenderMode(RenderMode),
    SaveSettings,
    SaveSettingsDebounced,
    SaveWardrobe,
    SaveWardrobeDebounced,
    FlushPendingSaves,
    SaveClientUid(String),
    BroadcastSnapshot,
    OpenPanel { tab: Option<PanelTabTarget> },
    Shutdown,
}

impl DaemonEffect {
    #[inline]
    pub fn shell(cmd: ShellCommand) -> Self {
        Self::Shell(Box::new(cmd))
    }

    #[inline]
    pub fn visit(cmd: VisitCommand) -> Self {
        Self::Visit(Box::new(cmd))
    }

    #[inline]
    pub const fn open_panel() -> Self {
        Self::OpenPanel { tab: None }
    }

    #[inline]
    pub const fn open_panel_tab(tab: PanelTabTarget) -> Self {
        Self::OpenPanel { tab: Some(tab) }
    }
}

#[inline]
pub fn door_policy_to_wire(policy: DoorPolicy) -> VisitDoorPolicy {
    match policy {
        DoorPolicy::Open => VisitDoorPolicy::All,
        DoorPolicy::Friends => VisitDoorPolicy::Friends,
        DoorPolicy::Closed => VisitDoorPolicy::Dnd,
    }
}

#[inline]
fn higher_pacing_tier(a: FpsPacingTier, b: FpsPacingTier) -> FpsPacingTier {
    if a.target_fps() >= b.target_fps() {
        a
    } else {
        b
    }
}

#[inline]
fn step_hover_factor(current: f32, target: f32, dt_secs: f32) -> f32 {
    if !dt_secs.is_finite() || dt_secs <= 0.0 {
        return current;
    }
    let alpha = 1.0 - (-HOVER_FADE_RATE * dt_secs).exp();
    let next = current + (target - current) * alpha;
    if (next - target).abs() <= 0.004 {
        target
    } else {
        next.clamp(HOVER_FADE_OPACITY_MULTIPLIER, 1.0)
    }
}

#[inline]
fn map_visit_collar(collar: VisitCollarColor) -> CollarColor {
    match collar {
        VisitCollarColor::None => CollarColor::None,
        VisitCollarColor::Red => CollarColor::Red,
        VisitCollarColor::Blue => CollarColor::Blue,
        VisitCollarColor::Pink => CollarColor::Pink,
        VisitCollarColor::Green => CollarColor::Green,
    }
}

/// Apply inbound [`VisitCatAppearance`] (`room_joined` / `v_skin`) onto [`GuestPetState`],
/// filtering `accessories` strictly to recognized built-in accessory IDs + `headset` + colors +
/// clamped transforms while silently skipping unknown remote custom / Skin Plaza IDs.
fn apply_visit_appearance_to_guest(guest: &mut GuestPetState, app: &VisitCatAppearance) {
    let clean_breed = app.skin.id.trim();
    if !clean_breed.is_empty() {
        guest.breed = clean_breed.to_string();
    }
    guest.collar_color = map_visit_collar(app.collar);

    if app.name_tag.enabled {
        let clean_name = sanitize_cat_name_tag(&app.name_tag.name);
        guest.name_tag = if clean_name.is_empty() {
            None
        } else {
            Some(clean_name)
        };
    } else {
        guest.name_tag = None;
    }
    guest.name_tag_material = app
        .name_tag
        .material
        .as_deref()
        .map(NameTagMaterial::from_wire_str)
        .unwrap_or(NameTagMaterial::Silver);

    let mut loadout = AccessoryLoadout::default();
    if let Some(acc) = &app.accessories {
        let filter_slot = |slot: WardrobeSlot, raw: Option<&str>| -> Option<String> {
            raw.map(str::trim)
                .filter(|id| is_builtin_accessory_for_slot(slot, id))
                .map(ToString::to_string)
        };

        loadout.head_top = filter_slot(WardrobeSlot::HeadTop, acc.head_top.as_deref());
        if loadout.head_top.is_some() {
            loadout.head_top_color = acc.head_top_color.as_deref().and_then(normalize_hex_color);
            loadout.head_top_accent = acc.head_top_accent.as_deref().and_then(normalize_hex_color);
        }

        loadout.face = filter_slot(WardrobeSlot::Face, acc.face.as_deref());
        if loadout.face.is_some() {
            loadout.face_color = acc.face_color.as_deref().and_then(normalize_hex_color);
            loadout.face_accent = acc.face_accent.as_deref().and_then(normalize_hex_color);
        }

        loadout.neck = filter_slot(WardrobeSlot::Neck, acc.neck.as_deref());
        if loadout.neck.is_some() {
            loadout.neck_color = acc.neck_color.as_deref().and_then(normalize_hex_color);
            loadout.neck_accent = acc.neck_accent.as_deref().and_then(normalize_hex_color);
        }

        loadout.headset = acc.headset.unwrap_or(false);

        for (slot_key, raw_tf) in &acc.transforms {
            let keep = match slot_key.as_str() {
                "headTop" => loadout.head_top.is_some(),
                "face" => loadout.face.is_some(),
                "neck" => loadout.neck.is_some(),
                HEADSET_SLOT_KEY => loadout.headset,
                _ => false,
            };
            if keep {
                let clamped = raw_tf.normalized();
                if !clamped.is_default() {
                    loadout.transforms.insert(slot_key.clone(), clamped);
                }
            }
        }
    }
    guest.wardrobe = loadout;
}

/// Map a logical XKB `key_id` + hand classification into official 4-zone (`0..=3`) `v_key` pulse.
#[inline]
pub fn classify_visit_key_zone(key_id: &str, is_left_hand: bool) -> u8 {
    match key_id {
        "tab" | "caps" | "shift" | "ctrl" | "alt" | "super" | "esc" | "grave" => 0,
        "enter" | "backspace" | "delete" | "space" | "up" | "down" | "left" | "right" => 3,
        _ if is_left_hand => 1,
        _ => 2,
    }
}

fn map_expression_slot(slot: u8) -> Option<PetExpression> {
    match slot {
        0 => Some(PetExpression::Neutral),
        1 => Some(PetExpression::Happy),
        2 => Some(PetExpression::Squint),
        3 => Some(PetExpression::Surprised),
        4 => Some(PetExpression::Sleepy),
        5 => Some(PetExpression::Love),
        6 => Some(PetExpression::Wink),
        _ => None,
    }
}

fn status_notice_for_input(status: &InputAccessStatus) -> Option<String> {
    match status {
        InputAccessStatus::Active { .. } => None,
        InputAccessStatus::PermissionDenied { hint } => Some(hint.clone()),
        InputAccessStatus::NoDevices => {
            Some("No readable /dev/input/event* keyboard or pointer devices detected.".to_string())
        }
    }
}

fn load_friends_from_extra(settings: &ProfileSettings) -> Vec<VisitFriendSummary> {
    let Some(arr) = settings
        .extra
        .get(EXTRA_KEY_VISIT_FRIENDS)
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };

    let mut out: Vec<VisitFriendSummary> = Vec::new();
    for item in arr {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let raw_uid = obj.get("uid").and_then(Value::as_str).unwrap_or("");
        let uid = normalize_visit_uid_input(raw_uid);
        if uid.is_empty() || !is_valid_visit_uid(&uid) {
            continue;
        }
        if out.iter().any(|f| f.uid.eq_ignore_ascii_case(&uid)) {
            continue;
        }
        let nick = obj
            .get("nick")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&uid)
            .to_string();
        let remark = obj
            .get("remark")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let breed = obj
            .get("breed")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        out.push(VisitFriendSummary {
            uid,
            nick,
            remark,
            breed,
            online: false,
        });
    }
    out
}

fn resolve_initial_visit_nick(settings: &ProfileSettings, pet: &PetState) -> String {
    let base_nick = settings
        .extra
        .get(EXTRA_KEY_VISIT_NICK)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(saved) = base_nick {
        return saved.chars().take(16).collect();
    }
    let main_scene = MainPetScene::from_profile(pet.clone(), settings);
    if let Some(tag) = main_scene.name_tag {
        return tag.chars().take(16).collect();
    }
    breed_palette(&settings.cat_breed).name_zh.to_string()
}

/// Deterministically resolve the active [`CompositorAwarenessBackend`] and effective
/// [`CompositorAwarenessState`] with strict `$NIRI_SOCKET` (`NiriIpc`) priority over
/// `zwlr_foreign_toplevel_management_v1` (`ForeignToplevel`) (ADR 0012).
pub fn resolve_compositor_awareness(
    niri_state: &CompositorAwarenessState,
    foreign_state: &CompositorAwarenessState,
) -> (CompositorAwarenessBackend, CompositorAwarenessState) {
    if niri_state.available {
        (CompositorAwarenessBackend::NiriIpc, niri_state.clone())
    } else if foreign_state.available {
        (
            CompositorAwarenessBackend::ForeignToplevel,
            foreign_state.clone(),
        )
    } else {
        (
            CompositorAwarenessBackend::None,
            CompositorAwarenessState::unavailable(),
        )
    }
}

/// Pure, headless-testable daemon orchestrator state machine.
#[derive(Debug, Clone)]
pub struct DaemonCore {
    pub settings: ProfileSettings,
    pub wardrobe: WardrobeState,
    pub profile_dir: Option<PathBuf>,
    pub wardrobe_notice: Option<String>,
    pub pet: PetState,
    pub guest: Option<GuestPetState>,
    pub pet_visible: bool,
    pub main_hovered: bool,
    pub guest_hovered: bool,
    pub overlay_mode: OverlayMode,
    pub active_render_mode: RenderMode,
    pub render_fallback_notice: Option<String>,
    pub grab_coordinate_mode: GrabCoordinateMode,
    pub connected_outputs: Vec<ConnectedOutput>,
    pub active_output: Option<String>,
    pub output_logical_size: Option<(u32, u32)>,
    pub niri_compositor_state: CompositorAwarenessState,
    pub foreign_toplevel_state: CompositorAwarenessState,
    pub compositor_awareness_backend: CompositorAwarenessBackend,
    pub compositor_state: CompositorAwarenessState,
    compositor_hidden: bool,
    pub input_status: InputAccessStatus,
    pub virtual_cursor: [f32; 2],
    held_mouse_buttons: std::collections::BTreeSet<kurocat_input::MouseBtn>,
    pub visit: VisitStatusSummary,
    pub door_policy: DoorPolicy,
    pub pending_incoming_knock: Option<VisitIncomingKnock>,
    pub outgoing_knock_target: Option<String>,
    pub active_inline_chat: Option<SurfaceId>,
    pub active_context_menu: Option<(SurfaceId, ContextMenuState)>,
    key_pulse_cooldown_secs: f32,
    main_hover_opacity_factor: f32,
    guest_hover_opacity_factor: f32,
    purr_doze_cooldown_secs: f32,
}

impl DaemonCore {
    /// Construct a fresh `DaemonCore` from loaded `ProfileSettings`, `.client-uid`, and `evdev` status.
    pub fn new(
        mut settings: ProfileSettings,
        client_uid: String,
        input_status: InputAccessStatus,
    ) -> Self {
        settings.normalize();
        let pet = PetState::from_profile(&settings);
        let door_policy = DoorPolicy::from_settings(&settings);
        let my_nick = resolve_initial_visit_nick(&settings, &pet);
        let dock_mode = settings
            .extra
            .get(EXTRA_KEY_VISIT_DOCK_MODE)
            .and_then(Value::as_str)
            .map(GuestDockMode::from_wire_str)
            .unwrap_or(GuestDockMode::Beside);
        let my_prop = settings
            .extra
            .get(EXTRA_KEY_VISIT_PROP)
            .and_then(Value::as_str)
            .map(CompanionProp::from_wire_str)
            .unwrap_or(CompanionProp::Cushion);
        let friends = load_friends_from_extra(&settings);

        let visit = VisitStatusSummary {
            my_uid: client_uid,
            my_nick,
            connection: VisitConnectionState::Offline,
            phase: VisitSessionPhase::Idle,
            rtt_ms: None,
            online_count: 1,
            active_guest_uid: None,
            active_guest_nick: None,
            active_guest_breed: None,
            dock_mode,
            my_prop,
            guest_prop: CompanionProp::Cushion,
            incoming_knock_from: None,
            pending_friend_requests: Vec::new(),
            friends,
            notice: None,
        };

        let initial_render_mode = settings.render_mode_enum();

        Self {
            settings,
            wardrobe: WardrobeState::default(),
            profile_dir: None,
            wardrobe_notice: None,
            pet,
            guest: None,
            pet_visible: true,
            main_hovered: false,
            guest_hovered: false,
            overlay_mode: OverlayMode::OverlaySurface,
            active_render_mode: initial_render_mode,
            render_fallback_notice: None,
            grab_coordinate_mode: GrabCoordinateMode::Unprobed,
            connected_outputs: Vec::new(),
            active_output: None,
            output_logical_size: None,
            niri_compositor_state: CompositorAwarenessState::unavailable(),
            foreign_toplevel_state: CompositorAwarenessState::unavailable(),
            compositor_awareness_backend: CompositorAwarenessBackend::None,
            compositor_state: CompositorAwarenessState::unavailable(),
            compositor_hidden: false,
            input_status,
            virtual_cursor: [0.5, 0.5],
            held_mouse_buttons: std::collections::BTreeSet::new(),
            visit,
            door_policy,
            pending_incoming_knock: None,
            outgoing_knock_target: None,
            active_inline_chat: None,
            active_context_menu: None,
            key_pulse_cooldown_secs: 0.0,
            main_hover_opacity_factor: 1.0,
            guest_hover_opacity_factor: 1.0,
            purr_doze_cooldown_secs: 0.0,
        }
    }

    /// Attach a preloaded [`WardrobeState`] (`wardrobe.json`) onto this [`DaemonCore`].
    pub fn with_wardrobe(mut self, mut wardrobe: WardrobeState) -> Self {
        wardrobe.normalize();
        self.wardrobe = wardrobe;
        self
    }

    /// Attach the **Drop-In Profile** directory (`~/.config/kuro-cat-pet/`) for `.glb` sidecar import/remove.
    pub fn with_profile_dir(mut self, profile_dir: impl Into<PathBuf>) -> Self {
        self.profile_dir = Some(profile_dir.into());
        self
    }

    #[inline]
    fn main_hover_target_factor(&self) -> f32 {
        if self.settings.hover_fade_enabled() && self.main_hovered {
            HOVER_FADE_OPACITY_MULTIPLIER
        } else {
            1.0
        }
    }

    #[inline]
    fn guest_hover_target_factor(&self) -> f32 {
        if self.settings.hover_fade_enabled() && self.guest.is_some() && self.guest_hovered {
            HOVER_FADE_OPACITY_MULTIPLIER
        } else {
            1.0
        }
    }

    #[inline]
    fn is_hover_fade_animating(&self) -> bool {
        (self.main_hover_opacity_factor - self.main_hover_target_factor()).abs() > 0.004
            || (self.guest.is_some()
                && (self.guest_hover_opacity_factor - self.guest_hover_target_factor()).abs()
                    > 0.004)
    }

    #[inline]
    fn is_purr_audible(&self) -> bool {
        AudioConfig::from_profile(&self.settings)
            .effective_volume(SoundCue::Purr)
            .is_some()
    }

    #[inline]
    fn is_pet_dozing(&self) -> bool {
        !self.pet.paused
            && !self.pet.rig.is_dragging
            && (self.pet.rig.sleep_amount >= 0.45 || self.pet.expression == PetExpression::Sleepy)
    }

    /// Effective opacity (`0.05..=1.0`) applied to `SurfaceId::Main` after hover-fade multiplier.
    pub fn effective_main_opacity(&self) -> f32 {
        (self.pet.opacity * self.main_hover_opacity_factor).clamp(0.05, 1.0)
    }

    /// Effective opacity (`0.05..=1.0`) applied to `SurfaceId::VisitGuest` after hover-fade multiplier.
    pub fn effective_guest_opacity(&self) -> f32 {
        (self.pet.opacity * self.guest_hover_opacity_factor).clamp(0.05, 1.0)
    }

    /// Synchronize active runtime [`RenderMode`] and optional 2D fallback diagnostic notice
    /// reported by [`HybridPetRenderer`], emitting [`DaemonEffect::BroadcastSnapshot`] on change.
    pub fn sync_renderer_state(
        &mut self,
        active_mode: RenderMode,
        fallback_notice: Option<String>,
    ) -> Vec<DaemonEffect> {
        if self.active_render_mode != active_mode || self.render_fallback_notice != fallback_notice
        {
            let mode_changed = self.active_render_mode != active_mode;
            self.active_render_mode = active_mode;
            self.render_fallback_notice = fallback_notice;
            let mut effects = Vec::new();
            if mode_changed {
                self.sync_open_context_menu(&mut effects);
                if self.visit.phase == VisitSessionPhase::Visiting {
                    effects.push(DaemonEffect::visit(VisitCommand::SendSkin {
                        appearance: self.local_visit_appearance(),
                    }));
                }
            }
            effects.push(DaemonEffect::BroadcastSnapshot);
            effects
        } else {
            Vec::new()
        }
    }

    /// Build the live [`DaemonSnapshot`] pushed to connected `--panel` clients.
    pub fn snapshot(&self) -> DaemonSnapshot {
        DaemonSnapshot {
            settings: self.settings.clone(),
            wardrobe: self.wardrobe.clone(),
            paused: self.pet.paused,
            pet_visible: self.pet_visible,
            active_expression: self.pet.expression,
            overlay_mode: self.overlay_mode,
            active_render_mode: self.active_render_mode,
            render_fallback_notice: self.render_fallback_notice.clone(),
            grab_coordinate_mode: self.grab_coordinate_mode,
            global_input_active: self.input_status.is_active(),
            connected_outputs: self.connected_outputs.clone(),
            active_output: self.active_output.clone(),
            compositor_awareness_active: self.compositor_awareness_backend.is_active(),
            compositor_awareness_backend: self.compositor_awareness_backend,
            status_notice: status_notice_for_input(&self.input_status),
            wardrobe_notice: self.wardrobe_notice.clone(),
            visit: self.visit.clone(),
        }
    }

    /// Build the initial [`RenderScene`] for `SurfaceId::Main`.
    pub fn build_main_scene(&self) -> RenderScene {
        let mut pet = self.pet.clone();
        pet.opacity = self.effective_main_opacity();
        RenderScene::Main(
            MainPetScene::from_profile(pet, &self.settings)
                .with_wardrobe(self.wardrobe.clone())
                .with_optional_profile_dir(self.profile_dir.clone()),
        )
    }

    /// Build the [`RenderScene`] for `SurfaceId::VisitGuest`.
    pub fn build_guest_scene(&self, guest: &GuestPetState) -> RenderScene {
        RenderScene::Guest(
            GuestPetScene::new(guest.clone())
                .with_optional_name_tag(guest.name_tag.clone())
                .with_name_tag_material(guest.name_tag_material)
                .with_loadout(guest.wardrobe.clone())
                .with_opacity(self.effective_guest_opacity())
                .with_white_keyboard(self.settings.white_keyboard)
                .with_keyboard_orientation(self.settings.keyboard_orientation_mode())
                .with_plush_fur_3d(self.settings.plush_fur_3d_enabled()),
        )
    }

    /// Build [`VisitClientConfig`] for `kurocat-visit` startup.
    pub fn build_visit_client_config(&self, ws_url: &str) -> VisitClientConfig {
        let token = self
            .settings
            .extra
            .get(EXTRA_KEY_VISIT_TOKEN)
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let mut cfg = VisitClientConfig::new(
            self.visit.my_uid.clone(),
            self.visit.my_nick.clone(),
            self.settings.cat_breed.clone(),
        )
        .with_ws_url(ws_url.to_string())
        .with_endpoint_policy(EndpointPolicy::AllowLoopback)
        .with_door_policy(door_policy_to_wire(self.door_policy), self.friend_uids());
        cfg.token = token;
        cfg
    }

    /// Update live `InputAccessStatus` (e.g. after hotplug rescan or live ACL grant).
    pub fn sync_input_status(&mut self, next: InputAccessStatus) -> Vec<DaemonEffect> {
        if self.input_status == next {
            return Vec::new();
        }
        self.input_status = next;
        vec![DaemonEffect::BroadcastSnapshot]
    }

    /// Returns `true` when pet surfaces are currently unmapped at 0 FPS by `Compositor Awareness`.
    #[inline]
    pub fn is_compositor_hidden(&self) -> bool {
        self.compositor_hidden
    }

    /// Returns `true` when pet surfaces should be mapped on screen (`user_pet_visible && !compositor_hidden`).
    #[inline]
    pub fn effective_visible(&self) -> bool {
        self.pet_visible && !self.is_compositor_hidden()
    }

    /// Process a normalized [`CompositorAwarenessState`] snapshot from `$NIRI_SOCKET` (`NiriIpc`).
    ///
    /// Enforces strict `$NIRI_SOCKET` priority over `zwlr_foreign_toplevel_management_v1` (ADR 0012).
    pub fn on_compositor_event(&mut self, state: CompositorAwarenessState) -> Vec<DaemonEffect> {
        if self.niri_compositor_state == state {
            return Vec::new();
        }
        self.niri_compositor_state = state;
        self.reconcile_compositor_awareness()
    }

    /// Process a normalized [`CompositorAwarenessState`] snapshot from Wayland
    /// `zwlr_foreign_toplevel_management_v1` (`ForeignToplevel`), deferring strictly to `$NIRI_SOCKET`
    /// whenever Niri IPC is active.
    pub fn on_foreign_toplevel_event(
        &mut self,
        state: CompositorAwarenessState,
    ) -> Vec<DaemonEffect> {
        if self.foreign_toplevel_state == state {
            return Vec::new();
        }
        self.foreign_toplevel_state = state;
        self.reconcile_compositor_awareness()
    }

    fn reconcile_compositor_awareness(&mut self) -> Vec<DaemonEffect> {
        let (next_backend, next_state) =
            resolve_compositor_awareness(&self.niri_compositor_state, &self.foreign_toplevel_state);
        let prev_backend = self.compositor_awareness_backend;
        let prev_available = self.compositor_state.available;
        if prev_backend == next_backend && self.compositor_state == next_state {
            return Vec::new();
        }
        self.compositor_awareness_backend = next_backend;
        self.compositor_state = next_state;

        let mut effects = Vec::new();
        self.sync_compositor_visibility(&mut effects);
        if prev_backend != self.compositor_awareness_backend
            || prev_available != self.compositor_state.available
        {
            effects.push(DaemonEffect::BroadcastSnapshot);
        }
        effects
    }

    fn effective_active_output_name(&self) -> Option<&str> {
        self.active_output
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                self.settings
                    .display_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
    }

    fn should_hide_by_compositor(&self) -> bool {
        if !self.compositor_state.available {
            return false;
        }

        if self.compositor_awareness_backend.supports_overview_hide()
            && self.settings.hide_on_niri_overview()
            && self.compositor_state.overview_open
        {
            return true;
        }

        if self.settings.yield_on_fullscreen {
            if let Some(active_out) = self.effective_active_output_name() {
                if self
                    .compositor_state
                    .fullscreen_outputs
                    .contains(active_out)
                {
                    return true;
                }
            } else if self.connected_outputs.len() <= 1
                && !self.compositor_state.fullscreen_outputs.is_empty()
            {
                return true;
            }
        }

        if self
            .compositor_state
            .focused_app_id
            .as_deref()
            .is_some_and(|app_id| self.settings.matches_niri_hide_app_id(app_id))
        {
            return true;
        }

        if let Some(active_out) = self.effective_active_output_name() {
            if self
                .compositor_state
                .active_output_app_ids
                .get(active_out)
                .is_some_and(|ids| {
                    ids.iter()
                        .any(|app_id| self.settings.matches_niri_hide_app_id(app_id))
                })
            {
                return true;
            }
        }

        false
    }

    fn emit_effective_visibility_transition(
        &mut self,
        prev_effective: bool,
        effects: &mut Vec<DaemonEffect>,
    ) -> bool {
        let next_effective = self.effective_visible();
        if prev_effective == next_effective {
            return false;
        }

        if next_effective {
            effects.push(self.update_main_scene_effect());
            effects.push(DaemonEffect::shell(ShellCommand::SetSurfaceVisible {
                surface: SurfaceId::Main,
                visible: true,
            }));
            if let Some(guest_ref) = &self.guest {
                let guest_scene = self.build_guest_scene(guest_ref);
                effects.push(DaemonEffect::shell(ShellCommand::UpdateScene {
                    surface: SurfaceId::VisitGuest,
                    scene: Box::new(guest_scene),
                }));
                effects.push(DaemonEffect::shell(ShellCommand::SetSurfaceVisible {
                    surface: SurfaceId::VisitGuest,
                    visible: true,
                }));
            }
        } else {
            self.active_inline_chat = None;
            if self.active_context_menu.take().is_some() {
                effects.push(DaemonEffect::shell(ShellCommand::CloseContextMenu));
            }
            effects.push(DaemonEffect::shell(ShellCommand::SetSurfaceVisible {
                surface: SurfaceId::Main,
                visible: false,
            }));
            if self.guest.is_some() {
                effects.push(DaemonEffect::shell(ShellCommand::SetSurfaceVisible {
                    surface: SurfaceId::VisitGuest,
                    visible: false,
                }));
            }
        }
        true
    }

    fn sync_compositor_visibility(&mut self, effects: &mut Vec<DaemonEffect>) -> bool {
        let should_hide = self.should_hide_by_compositor();
        if self.compositor_hidden == should_hide {
            return false;
        }
        let prev_effective = self.effective_visible();
        self.compositor_hidden = should_hide;
        if should_hide {
            self.main_hovered = false;
            self.guest_hovered = false;
            self.main_hover_opacity_factor = 1.0;
            self.guest_hover_opacity_factor = 1.0;
        }
        tracing::debug!(
            "Compositor Awareness visibility changed: compositor_hidden={} user_pet_visible={} effective_visible={} (overview_open={}, fullscreen_outputs={:?}, focused_app_id={:?})",
            self.compositor_hidden,
            self.pet_visible,
            self.effective_visible(),
            self.compositor_state.overview_open,
            self.compositor_state.fullscreen_outputs,
            self.compositor_state.focused_app_id
        );

        self.emit_effective_visibility_transition(prev_effective, effects)
    }

    fn friend_uids(&self) -> Vec<String> {
        sanitize_friend_uids(self.visit.friends.iter().map(|f| f.uid.as_str()))
    }

    fn local_visit_accessories(&self) -> VisitAccessoryPayload {
        let builtin_slot_id = |slot: WardrobeSlot| -> Option<String> {
            self.wardrobe
                .equipped_slot(slot)
                .filter(|id| is_builtin_accessory_for_slot(slot, id))
                .map(ToString::to_string)
        };

        let head_top = builtin_slot_id(WardrobeSlot::HeadTop);
        let (head_top_color, head_top_accent) = if head_top.is_some() {
            (
                self.wardrobe
                    .slot_color(WardrobeSlot::HeadTop)
                    .and_then(normalize_hex_color),
                self.wardrobe
                    .slot_accent(WardrobeSlot::HeadTop)
                    .and_then(normalize_hex_color),
            )
        } else {
            (None, None)
        };

        let face = builtin_slot_id(WardrobeSlot::Face);
        let (face_color, face_accent) = if face.is_some() {
            (
                self.wardrobe
                    .slot_color(WardrobeSlot::Face)
                    .and_then(normalize_hex_color),
                self.wardrobe
                    .slot_accent(WardrobeSlot::Face)
                    .and_then(normalize_hex_color),
            )
        } else {
            (None, None)
        };

        let neck = builtin_slot_id(WardrobeSlot::Neck);
        let (neck_color, neck_accent) = if neck.is_some() {
            (
                self.wardrobe
                    .slot_color(WardrobeSlot::Neck)
                    .and_then(normalize_hex_color),
                self.wardrobe
                    .slot_accent(WardrobeSlot::Neck)
                    .and_then(normalize_hex_color),
            )
        } else {
            (None, None)
        };

        let headset = self.wardrobe.headset_enabled();
        let mut transforms = std::collections::BTreeMap::new();
        for (slot, active) in [
            (WardrobeSlot::HeadTop, head_top.is_some()),
            (WardrobeSlot::Face, face.is_some()),
            (WardrobeSlot::Neck, neck.is_some()),
        ] {
            if active {
                let tf = self.wardrobe.slot_transform(slot);
                if !tf.is_default() {
                    transforms.insert(slot.as_wire_str().to_string(), tf);
                }
            }
        }
        if headset {
            let htf = self.wardrobe.headset_transform();
            if !htf.is_default() {
                transforms.insert(HEADSET_SLOT_KEY.to_string(), htf);
            }
        }

        VisitAccessoryPayload {
            head_top,
            head_top_color,
            head_top_accent,
            face,
            face_color,
            face_accent,
            neck,
            neck_color,
            neck_accent,
            headset: Some(headset),
            transforms,
            community_codes: std::collections::BTreeMap::new(),
            custom_slot_short_codes: std::collections::BTreeMap::new(),
            extra: serde_json::Map::new(),
        }
    }

    /// Build the outbound [`VisitCatAppearance`] for `knock`, `match_join`, and `v_skin`,
    /// carrying the active `renderMode`, collar, visible fish `nameTag` + material, and
    /// recognized built-in **Wardrobe Loadout** (never leaking local-only `.glb` file paths).
    pub fn local_visit_appearance(&self) -> VisitCatAppearance {
        let main_scene = MainPetScene::from_profile(self.pet.clone(), &self.settings);
        let mut appearance = VisitCatAppearance::from_breed(
            &self.settings.cat_breed,
            main_scene.name_tag.as_deref(),
        );
        appearance.render_mode = Some(match self.active_render_mode {
            RenderMode::TwoD => VisitRenderDim::TwoD,
            RenderMode::ThreeD => VisitRenderDim::ThreeD,
        });
        appearance.collar = match main_scene.collar_color {
            CollarColor::None => VisitCollarColor::None,
            CollarColor::Red => VisitCollarColor::Red,
            CollarColor::Blue => VisitCollarColor::Blue,
            CollarColor::Pink => VisitCollarColor::Pink,
            CollarColor::Green => VisitCollarColor::Green,
        };
        appearance.name_tag.material = Some(main_scene.name_tag_material.as_wire_str().to_string());
        appearance.accessories = Some(self.local_visit_accessories());
        appearance
    }

    fn update_main_scene_effect(&self) -> DaemonEffect {
        DaemonEffect::shell(ShellCommand::UpdateScene {
            surface: SurfaceId::Main,
            scene: Box::new(self.build_main_scene()),
        })
    }

    fn update_guest_scene_effect(&self) -> Option<DaemonEffect> {
        self.guest.as_ref().map(|guest_ref| {
            DaemonEffect::shell(ShellCommand::UpdateScene {
                surface: SurfaceId::VisitGuest,
                scene: Box::new(self.build_guest_scene(guest_ref)),
            })
        })
    }

    fn sync_friends_to_extra(&mut self) {
        let serialized: Vec<Value> = self
            .visit
            .friends
            .iter()
            .map(|f| {
                let mut obj = serde_json::Map::new();
                obj.insert("uid".to_string(), json!(f.uid));
                obj.insert("nick".to_string(), json!(f.nick));
                if let Some(remark) = &f.remark {
                    obj.insert("remark".to_string(), json!(remark));
                }
                if let Some(breed) = &f.breed {
                    obj.insert("breed".to_string(), json!(breed));
                }
                Value::Object(obj)
            })
            .collect();
        self.settings.extra.insert(
            EXTRA_KEY_VISIT_FRIENDS.to_string(),
            Value::Array(serialized),
        );
    }

    fn upsert_saved_friend(
        &mut self,
        raw_uid: &str,
        nick: Option<String>,
        remark: Option<String>,
        breed: Option<String>,
    ) -> Option<String> {
        let clean_uid = normalize_visit_uid(raw_uid)?;
        if clean_uid.eq_ignore_ascii_case(&self.visit.my_uid) {
            return None;
        }

        let clean_nick = nick
            .map(|s| s.trim().chars().take(16).collect::<String>())
            .filter(|s| !s.is_empty());
        let clean_remark = remark
            .map(|s| s.trim().chars().take(16).collect::<String>())
            .filter(|s| !s.is_empty());
        let clean_breed = breed
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        if let Some(existing) = self
            .visit
            .friends
            .iter_mut()
            .find(|f| f.uid.eq_ignore_ascii_case(&clean_uid))
        {
            if let Some(n) = clean_nick {
                existing.nick = n;
            }
            if clean_remark.is_some() {
                existing.remark = clean_remark;
            }
            if clean_breed.is_some() {
                existing.breed = clean_breed;
            }
        } else {
            self.visit.friends.push(VisitFriendSummary {
                uid: clean_uid.clone(),
                nick: clean_nick.unwrap_or_else(|| clean_uid.clone()),
                remark: clean_remark,
                breed: clean_breed,
                online: false,
            });
        }

        Some(clean_uid)
    }

    fn clear_active_guest_fields(&mut self) {
        self.visit.active_guest_uid = None;
        self.visit.active_guest_nick = None;
        self.visit.active_guest_breed = None;
        self.visit.guest_prop = CompanionProp::Cushion;
        self.guest_hovered = false;
        self.guest_hover_opacity_factor = 1.0;
        if self.active_inline_chat == Some(SurfaceId::VisitGuest) {
            self.active_inline_chat = None;
        }
        if self
            .active_context_menu
            .as_ref()
            .is_some_and(|(s, _)| *s == SurfaceId::VisitGuest)
        {
            self.active_context_menu = None;
        }
    }

    fn execute_context_menu_action(&mut self, action: ContextMenuAction) -> Vec<DaemonEffect> {
        match action {
            ContextMenuAction::OpenPanelTab(tab) => vec![DaemonEffect::open_panel_tab(tab)],
            ContextMenuAction::SetRenderMode(mode) => {
                self.on_panel_command(PanelCommand::SetRenderMode { mode })
            }
            ContextMenuAction::ToggleSection(_) => Vec::new(),
            ContextMenuAction::SetBreed(breed) => {
                self.on_panel_command(PanelCommand::SetBreed { breed })
            }
            ContextMenuAction::SetExpression(expression) => {
                self.on_panel_command(PanelCommand::SetExpression { expression })
            }
            ContextMenuAction::SetPaused(paused) => {
                self.on_panel_command(PanelCommand::SetPaused { paused })
            }
            ContextMenuAction::SetSoundMuted(sound_muted) => {
                self.on_panel_command(PanelCommand::SetSoundConfig {
                    sound_enabled: self.settings.sound_enabled,
                    typing_sound_enabled: self.settings.typing_sound_enabled,
                    idle_purr_enabled: self.settings.idle_purr_enabled,
                    sound_muted,
                    sound_volume: self.settings.sound_volume,
                })
            }
            ContextMenuAction::SetClickThroughLocked(locked) => {
                self.on_panel_command(PanelCommand::SetClickThroughLocked { locked })
            }
            ContextMenuAction::HidePet => {
                self.on_panel_command(PanelCommand::SetPetVisible { visible: false })
            }
            ContextMenuAction::ResetPosition => self.reset_position(),
            ContextMenuAction::Quit => vec![DaemonEffect::Shutdown],
            ContextMenuAction::PetGuest => {
                let mut effects = Vec::new();
                if let Some(guest) = &mut self.guest {
                    guest.trigger_head_click();
                }
                effects.push(DaemonEffect::PlaySound(SoundCue::PetClick));
                if self.is_purr_audible() {
                    effects.push(DaemonEffect::PlaySound(SoundCue::Purr));
                }
                if self.effective_visible() {
                    if let Some(fx) = self.update_guest_scene_effect() {
                        effects.push(fx);
                    }
                }
                if self.visit.phase == VisitSessionPhase::Visiting {
                    effects.push(DaemonEffect::visit(VisitCommand::SendPet {
                        kind: VisitPetKind::Head,
                    }));
                }
                effects
            }
            ContextMenuAction::SetCompanionProp(prop) => {
                self.on_panel_command(PanelCommand::VisitSetProp { prop })
            }
            ContextMenuAction::SetDockMode(mode) => {
                self.on_panel_command(PanelCommand::VisitSetDockMode { mode })
            }
            ContextMenuAction::SetGuestTypingFeedback(enabled) => {
                self.on_panel_command(PanelCommand::SetVisitGuestShowTyping { enabled })
            }
            ContextMenuAction::DisconnectVisit => {
                self.on_panel_command(PanelCommand::VisitDisconnect)
            }
        }
    }

    fn sync_open_context_menu(&mut self, effects: &mut Vec<DaemonEffect>) {
        if self.active_context_menu.is_none() {
            return;
        }
        if self.settings.click_through_locked || !self.effective_visible() {
            self.active_context_menu = None;
            effects.push(DaemonEffect::shell(ShellCommand::CloseContextMenu));
            return;
        }
        let snap = self.snapshot();
        if let Some((_, menu)) = &mut self.active_context_menu {
            let before = menu.clone();
            menu.sync_snapshot(&snap);
            if *menu != before {
                effects.push(DaemonEffect::shell(ShellCommand::UpdateContextMenu {
                    menu: Box::new(menu.clone()),
                }));
            }
        }
    }

    fn reset_position(&mut self) -> Vec<DaemonEffect> {
        let mut effects = Vec::new();
        self.settings.x = None;
        self.settings.y = None;

        if let Some((mon_w, mon_h)) = self.output_logical_size {
            let (lw, lh) = scaled_logical_size(
                DEFAULT_LOGICAL_WIDTH,
                DEFAULT_LOGICAL_HEIGHT,
                self.settings.scale,
            );
            let (bx, by) = default_bottom_right_logical(
                lw,
                lh,
                mon_w,
                mon_h,
                DEFAULT_BOTTOM_RIGHT_PADDING.0,
                DEFAULT_BOTTOM_RIGHT_PADDING.1,
            );
            effects.push(DaemonEffect::shell(ShellCommand::SetPosition {
                surface: SurfaceId::Main,
                x: bx,
                y: by,
            }));
        }

        effects.push(DaemonEffect::SaveSettings);
        effects.push(DaemonEffect::BroadcastSnapshot);
        effects
    }

    fn set_door_policy(&mut self, policy: DoorPolicy) -> Vec<DaemonEffect> {
        self.door_policy = policy;
        policy.apply_to_settings(&mut self.settings);
        let mut effects = vec![
            DaemonEffect::visit(VisitCommand::UpdateDoorPolicy {
                policy: door_policy_to_wire(policy),
                friend_uids: self.friend_uids(),
            }),
            DaemonEffect::SaveSettings,
            DaemonEffect::BroadcastSnapshot,
        ];
        if policy != DoorPolicy::Closed && self.visit.connection == VisitConnectionState::Offline {
            effects.push(DaemonEffect::visit(VisitCommand::Connect));
        }
        effects
    }

    fn submit_local_chat(&mut self, raw_text: &str) -> Vec<DaemonEffect> {
        let trimmed = raw_text.trim();
        if trimmed.is_empty() {
            return Vec::new();
        }
        self.pet.show_default_bubble(trimmed);
        let mut effects = vec![DaemonEffect::PlaySound(SoundCue::BubblePop)];
        if self.effective_visible() {
            effects.push(self.update_main_scene_effect());
        }
        if self.visit.phase == VisitSessionPhase::Visiting {
            effects.push(DaemonEffect::visit(VisitCommand::SendBubble {
                text: trimmed.to_string(),
                preset_id: None,
            }));
        }
        effects
    }

    /// Recommended multi-tier FPS pacing tier across host and attached guest pets.
    pub fn pacing_tier(&self) -> FpsPacingTier {
        if !self.effective_visible() {
            return FpsPacingTier::DeepSleepStatic;
        }
        if self.is_hover_fade_animating() {
            return FpsPacingTier::Active;
        }
        let host_tier = self.pet.pacing_tier();
        let Some(guest) = &self.guest else {
            return host_tier;
        };
        higher_pacing_tier(host_tier, guest.pacing_tier())
    }

    /// Recommended Wayland render frame interval (`None` when frozen in `DeepSleepStatic`
    /// or suspended at 0 FPS while hidden manually or by `Compositor Awareness`).
    pub fn recommended_frame_interval(&self) -> Option<Duration> {
        if !self.effective_visible() {
            return None;
        }
        self.pacing_tier().frame_interval()
    }

    /// Recommended main-loop poll timeout combining `recommended_frame_interval()` with
    /// `fallback_poll` and any active `DeepSleepStatic` dozing purr timer (0 Hz rendering).
    pub fn recommended_poll_timeout(&self, fallback_poll: Duration) -> Option<Duration> {
        if let Some(frame_iv) = self.recommended_frame_interval() {
            return Some(frame_iv);
        }
        if self.effective_visible() && self.is_pet_dozing() && self.is_purr_audible() {
            let purr_wait = Duration::from_secs_f32(
                self.purr_doze_cooldown_secs
                    .clamp(0.05, DOZE_PURR_INTERVAL_SECS),
            );
            return Some(fallback_poll.min(purr_wait));
        }
        Some(fallback_poll)
    }

    fn tick_doze_purr(&mut self, dt_secs: f32, effects: &mut Vec<DaemonEffect>) {
        if dt_secs.is_finite()
            && dt_secs > 0.0
            && self.effective_visible()
            && self.is_pet_dozing()
            && self.is_purr_audible()
        {
            self.purr_doze_cooldown_secs = (self.purr_doze_cooldown_secs - dt_secs).max(0.0);
            if self.purr_doze_cooldown_secs <= 0.0 {
                effects.push(DaemonEffect::PlaySound(SoundCue::Purr));
                self.purr_doze_cooldown_secs = DOZE_PURR_INTERVAL_SECS;
            }
        } else {
            self.purr_doze_cooldown_secs = 0.0;
        }
    }

    /// Advance host and guest animation timelines by `dt_secs` (skipped at 0 FPS while hidden;
    /// in `DeepSleepStatic`, advances only non-rendering dozing purr without waking 30Hz rendering).
    pub fn on_tick(&mut self, dt_secs: f32) -> Vec<DaemonEffect> {
        if dt_secs.is_finite() && dt_secs > 0.0 {
            self.key_pulse_cooldown_secs = (self.key_pulse_cooldown_secs - dt_secs).max(0.0);
        }
        if !self.effective_visible() {
            self.purr_doze_cooldown_secs = 0.0;
            return Vec::new();
        }
        if self.pacing_tier() == FpsPacingTier::DeepSleepStatic {
            let mut effects = Vec::new();
            self.tick_doze_purr(dt_secs, &mut effects);
            return effects;
        }

        self.main_hover_opacity_factor = step_hover_factor(
            self.main_hover_opacity_factor,
            self.main_hover_target_factor(),
            dt_secs,
        );
        self.guest_hover_opacity_factor = step_hover_factor(
            self.guest_hover_opacity_factor,
            self.guest_hover_target_factor(),
            dt_secs,
        );

        let mut effects = Vec::with_capacity(3);
        self.pet.tick(dt_secs);
        self.tick_doze_purr(dt_secs, &mut effects);

        effects.push(self.update_main_scene_effect());

        if self.guest.is_some() {
            if let Some(guest) = &mut self.guest {
                guest.tick(dt_secs);
            }
            if let Some(guest_ref) = &self.guest {
                let scene = self.build_guest_scene(guest_ref);
                effects.push(DaemonEffect::shell(ShellCommand::UpdateScene {
                    surface: SurfaceId::VisitGuest,
                    scene: Box::new(scene),
                }));
            }
        }

        effects
    }

    /// Process a [`WaylandEvent`] emitted by [`WaylandShell`].
    pub fn on_wayland_event(&mut self, event: WaylandEvent) -> Vec<DaemonEffect> {
        let mut effects = Vec::new();

        match event {
            WaylandEvent::ModeDetected { mode } => {
                if self.overlay_mode != mode {
                    self.overlay_mode = mode;
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            WaylandEvent::GrabCoordinateModeDetected { mode } => {
                if self.grab_coordinate_mode != mode {
                    self.grab_coordinate_mode = mode;
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            WaylandEvent::OutputLogicalSizeChanged { width, height } => {
                self.output_logical_size = Some((width, height));
            }
            WaylandEvent::OutputsChanged {
                outputs,
                active_output,
            } => {
                if self.connected_outputs != outputs || self.active_output != active_output {
                    self.connected_outputs = outputs;
                    self.active_output = active_output;
                    self.sync_compositor_visibility(&mut effects);
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            WaylandEvent::ForeignToplevelAwarenessChanged { state } => {
                effects.extend(self.on_foreign_toplevel_event(state));
            }
            WaylandEvent::SurfaceDragStarted {
                surface: SurfaceId::Main,
            } => {
                self.pet.on_drag_start();
                effects.push(self.update_main_scene_effect());
            }
            WaylandEvent::SurfaceDragStarted {
                surface: SurfaceId::VisitGuest,
            } => {
                if let Some(guest) = &mut self.guest {
                    guest.rig.on_drag_start();
                }
                if let Some(fx) = self.update_guest_scene_effect() {
                    effects.push(fx);
                }
            }
            WaylandEvent::SurfaceDragged {
                surface: SurfaceId::Main,
                vx,
                vy,
            } => {
                self.pet.on_drag_move(vx, vy);
                effects.push(self.update_main_scene_effect());
            }
            WaylandEvent::SurfaceDragged {
                surface: SurfaceId::VisitGuest,
                vx,
                vy,
            } => {
                if let Some(guest) = &mut self.guest {
                    guest.rig.on_drag_move(vx, vy);
                }
                if let Some(fx) = self.update_guest_scene_effect() {
                    effects.push(fx);
                }
            }
            WaylandEvent::SurfaceDragEnded {
                surface: SurfaceId::Main,
            } => {
                self.pet.on_drag_end();
                effects.push(self.update_main_scene_effect());
            }
            WaylandEvent::SurfaceDragEnded {
                surface: SurfaceId::VisitGuest,
            } => {
                if let Some(guest) = &mut self.guest {
                    guest.rig.on_drag_end();
                }
                if let Some(fx) = self.update_guest_scene_effect() {
                    effects.push(fx);
                }
            }
            WaylandEvent::SurfaceMoved {
                surface: SurfaceId::Main,
                x,
                y,
            } => {
                if !should_recover_origin(x, y)
                    && (self.settings.x, self.settings.y) != (Some(x), Some(y))
                {
                    self.settings.x = Some(x);
                    self.settings.y = Some(y);
                    effects.push(DaemonEffect::SaveSettings);
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            WaylandEvent::SurfaceMoved {
                surface: SurfaceId::VisitGuest,
                ..
            } => {}
            WaylandEvent::PointerMoved {
                surface: SurfaceId::Main,
                logical_x,
                logical_y,
            } => {
                self.main_hovered = true;
                if !self.pet.paused {
                    let (lw, lh) = scaled_logical_size(
                        DEFAULT_LOGICAL_WIDTH,
                        DEFAULT_LOGICAL_HEIGHT,
                        self.settings.scale,
                    );
                    let nx = (logical_x as f32 / lw.max(1) as f32).clamp(0.0, 1.0);
                    let ny = (logical_y as f32 / lh.max(1) as f32).clamp(0.0, 1.0);
                    self.virtual_cursor = [nx, ny];
                    self.pet.set_cursor_target(nx, ny);
                }
            }
            WaylandEvent::PointerMoved {
                surface: SurfaceId::VisitGuest,
                logical_x,
                logical_y,
            } => {
                self.guest_hovered = true;
                if let Some(guest) = &mut self.guest {
                    let (lw, lh) = scaled_logical_size(
                        DEFAULT_LOGICAL_WIDTH,
                        DEFAULT_LOGICAL_HEIGHT,
                        self.settings.scale,
                    );
                    let nx = (logical_x as f32 / lw.max(1) as f32).clamp(0.0, 1.0);
                    let ny = (logical_y as f32 / lh.max(1) as f32).clamp(0.0, 1.0);
                    guest.rig.set_cursor_target(nx, ny);
                }
            }
            WaylandEvent::PointerLeft {
                surface: SurfaceId::Main,
            } => {
                self.main_hovered = false;
            }
            WaylandEvent::PointerLeft {
                surface: SurfaceId::VisitGuest,
            } => {
                self.guest_hovered = false;
            }
            WaylandEvent::SurfaceClicked {
                surface: SurfaceId::Main,
                zone,
            } => match zone {
                HitZone::Nose => {
                    self.pet.trigger_nose_click();
                    effects.push(DaemonEffect::PlaySound(SoundCue::PetClick));
                    effects.push(self.update_main_scene_effect());
                }
                HitZone::Chin => {
                    self.pet.trigger_chin_click();
                    effects.push(DaemonEffect::PlaySound(SoundCue::PetClick));
                    if self.is_purr_audible() {
                        effects.push(DaemonEffect::PlaySound(SoundCue::Purr));
                    }
                    effects.push(self.update_main_scene_effect());
                }
                HitZone::Tail => {
                    self.pet.trigger_tail_click();
                    effects.push(DaemonEffect::PlaySound(SoundCue::PetMeow));
                    effects.push(self.update_main_scene_effect());
                }
                HitZone::Head => {
                    self.pet.trigger_head_click();
                    effects.push(DaemonEffect::PlaySound(SoundCue::PetClick));
                    if self.is_purr_audible() {
                        effects.push(DaemonEffect::PlaySound(SoundCue::Purr));
                    }
                    effects.push(self.update_main_scene_effect());
                }
                HitZone::Body => {
                    self.pet.trigger_body_click();
                    effects.push(DaemonEffect::PlaySound(SoundCue::PetClick));
                    effects.push(self.update_main_scene_effect());
                }
                HitZone::Keyboard | HitZone::NameTag => {
                    if self.active_context_menu.take().is_some() {
                        effects.push(DaemonEffect::shell(ShellCommand::CloseContextMenu));
                    }
                    self.active_inline_chat = Some(SurfaceId::Main);
                    effects.push(DaemonEffect::shell(ShellCommand::SetInlineChat {
                        surface: SurfaceId::Main,
                        active: true,
                    }));
                }
                HitZone::None => {}
            },
            WaylandEvent::SurfaceClicked {
                surface: SurfaceId::VisitGuest,
                zone,
            } => match zone {
                HitZone::Nose => {
                    if let Some(guest) = &mut self.guest {
                        guest.trigger_nose_click();
                    }
                    effects.push(DaemonEffect::PlaySound(SoundCue::PetClick));
                    if let Some(fx) = self.update_guest_scene_effect() {
                        effects.push(fx);
                    }
                    if self.visit.phase == VisitSessionPhase::Visiting {
                        effects.push(DaemonEffect::visit(VisitCommand::SendBoop));
                    }
                }
                HitZone::Chin => {
                    if let Some(guest) = &mut self.guest {
                        guest.trigger_chin_click();
                    }
                    effects.push(DaemonEffect::PlaySound(SoundCue::PetClick));
                    if self.is_purr_audible() {
                        effects.push(DaemonEffect::PlaySound(SoundCue::Purr));
                    }
                    if let Some(fx) = self.update_guest_scene_effect() {
                        effects.push(fx);
                    }
                    if self.visit.phase == VisitSessionPhase::Visiting {
                        effects.push(DaemonEffect::visit(VisitCommand::SendPet {
                            kind: VisitPetKind::Chin,
                        }));
                    }
                }
                HitZone::Head => {
                    if let Some(guest) = &mut self.guest {
                        guest.trigger_head_click();
                    }
                    effects.push(DaemonEffect::PlaySound(SoundCue::PetClick));
                    if self.is_purr_audible() {
                        effects.push(DaemonEffect::PlaySound(SoundCue::Purr));
                    }
                    if let Some(fx) = self.update_guest_scene_effect() {
                        effects.push(fx);
                    }
                    if self.visit.phase == VisitSessionPhase::Visiting {
                        effects.push(DaemonEffect::visit(VisitCommand::SendPet {
                            kind: VisitPetKind::Head,
                        }));
                    }
                }
                HitZone::Body => {
                    if let Some(guest) = &mut self.guest {
                        guest.trigger_body_click();
                    }
                    effects.push(DaemonEffect::PlaySound(SoundCue::PetClick));
                    if let Some(fx) = self.update_guest_scene_effect() {
                        effects.push(fx);
                    }
                    if self.visit.phase == VisitSessionPhase::Visiting {
                        effects.push(DaemonEffect::visit(VisitCommand::SendPet {
                            kind: VisitPetKind::Head,
                        }));
                    }
                }
                HitZone::Tail => {
                    if let Some(guest) = &mut self.guest {
                        guest.trigger_tail_click();
                    }
                    effects.push(DaemonEffect::PlaySound(SoundCue::PetMeow));
                    if let Some(fx) = self.update_guest_scene_effect() {
                        effects.push(fx);
                    }
                    if self.visit.phase == VisitSessionPhase::Visiting {
                        effects.push(DaemonEffect::visit(VisitCommand::SendTail {
                            escalated: false,
                        }));
                    }
                }
                HitZone::Keyboard | HitZone::NameTag => {
                    if self.active_context_menu.take().is_some() {
                        effects.push(DaemonEffect::shell(ShellCommand::CloseContextMenu));
                    }
                    self.active_inline_chat = Some(SurfaceId::VisitGuest);
                    effects.push(DaemonEffect::shell(ShellCommand::SetInlineChat {
                        surface: SurfaceId::VisitGuest,
                        active: true,
                    }));
                }
                HitZone::None => {}
            },
            WaylandEvent::ContextMenuRequested {
                surface,
                x,
                y,
                serial,
            } => {
                if !self.settings.click_through_locked && self.effective_visible() {
                    let target = match surface {
                        SurfaceId::Main => Some(ContextMenuTarget::Main),
                        SurfaceId::VisitGuest if self.guest.is_some() => {
                            Some(ContextMenuTarget::Guest)
                        }
                        SurfaceId::VisitGuest => None,
                    };
                    if let Some(target) = target {
                        if let Some(chat_surface) = self.active_inline_chat.take() {
                            effects.push(DaemonEffect::shell(ShellCommand::SetInlineChat {
                                surface: chat_surface,
                                active: false,
                            }));
                        }
                        let menu = ContextMenuState::new(target, &self.snapshot());
                        self.active_context_menu = Some((surface, menu.clone()));
                        effects.push(DaemonEffect::shell(ShellCommand::OpenContextMenu {
                            surface,
                            x,
                            y,
                            serial,
                            menu: Box::new(menu),
                        }));
                    }
                }
            }
            WaylandEvent::ContextMenuPointerMove { x, y } => {
                if let Some((_, menu)) = &mut self.active_context_menu {
                    let hit_idx = layout_context_menu(menu).hit_test_entry(x as f32, y as f32);
                    if menu.set_hovered_entry(hit_idx) {
                        effects.push(DaemonEffect::shell(ShellCommand::UpdateContextMenu {
                            menu: Box::new(menu.clone()),
                        }));
                    }
                }
            }
            WaylandEvent::ContextMenuPointerLeave => {
                if let Some((_, menu)) = &mut self.active_context_menu {
                    if menu.clear_hover() {
                        effects.push(DaemonEffect::shell(ShellCommand::UpdateContextMenu {
                            menu: Box::new(menu.clone()),
                        }));
                    }
                }
            }
            WaylandEvent::ContextMenuPointerClick { x, y } => {
                let snap = self.snapshot();
                let outcome = self.active_context_menu.as_mut().and_then(|(_, menu)| {
                    let idx = layout_context_menu(menu).hit_test_entry(x as f32, y as f32)?;
                    menu.activate_entry(idx, &snap)
                });
                match outcome {
                    Some(ContextMenuActivation::SectionToggled(_)) => {
                        if let Some((_, menu)) = &self.active_context_menu {
                            effects.push(DaemonEffect::shell(ShellCommand::UpdateContextMenu {
                                menu: Box::new(menu.clone()),
                            }));
                        }
                    }
                    Some(ContextMenuActivation::ExecuteAndClose(action)) => {
                        self.active_context_menu = None;
                        effects.push(DaemonEffect::shell(ShellCommand::CloseContextMenu));
                        effects.extend(self.execute_context_menu_action(action));
                    }
                    None => {}
                }
            }
            WaylandEvent::ContextMenuKey { key } => {
                let snap = self.snapshot();
                let outcome = self
                    .active_context_menu
                    .as_mut()
                    .map(|(_, menu)| menu.handle_key(key, &snap));
                match outcome {
                    Some(ContextMenuKeyOutcome::FocusMoved)
                    | Some(ContextMenuKeyOutcome::SectionToggled(_)) => {
                        if let Some((_, menu)) = &self.active_context_menu {
                            effects.push(DaemonEffect::shell(ShellCommand::UpdateContextMenu {
                                menu: Box::new(menu.clone()),
                            }));
                        }
                    }
                    Some(ContextMenuKeyOutcome::Dismiss) => {
                        self.active_context_menu = None;
                        effects.push(DaemonEffect::shell(ShellCommand::CloseContextMenu));
                    }
                    Some(ContextMenuKeyOutcome::ExecuteAndClose(action)) => {
                        self.active_context_menu = None;
                        effects.push(DaemonEffect::shell(ShellCommand::CloseContextMenu));
                        effects.extend(self.execute_context_menu_action(action));
                    }
                    Some(ContextMenuKeyOutcome::Noop) | None => {}
                }
            }
            WaylandEvent::ContextMenuDismissed => {
                self.active_context_menu = None;
            }
            WaylandEvent::InlineChatSubmitted { surface, text } => {
                if self.active_inline_chat == Some(surface) {
                    self.active_inline_chat = None;
                }
                effects.extend(self.submit_local_chat(&text));
            }
            WaylandEvent::InlineChatClosed { surface } => {
                if self.active_inline_chat == Some(surface) {
                    self.active_inline_chat = None;
                }
            }
            WaylandEvent::OverlaySurfaceClosed { surface } => {
                if self
                    .active_context_menu
                    .as_ref()
                    .is_some_and(|(s, _)| *s == surface)
                {
                    self.active_context_menu = None;
                }
                if self.active_inline_chat == Some(surface) {
                    self.active_inline_chat = None;
                }
                match surface {
                    SurfaceId::Main => {
                        self.main_hovered = false;
                        self.main_hover_opacity_factor = 1.0;
                    }
                    SurfaceId::VisitGuest => {
                        self.guest_hovered = false;
                        self.guest_hover_opacity_factor = 1.0;
                    }
                }
                tracing::info!(
                    "Overlay Surface {:?} unmapped during output hotplug/DPMS; keeping daemon and Visit session alive",
                    surface
                );
            }
            WaylandEvent::SurfaceClosed {
                surface: SurfaceId::Main,
            } => {
                effects.push(DaemonEffect::Shutdown);
            }
            WaylandEvent::SurfaceClosed {
                surface: SurfaceId::VisitGuest,
            } => {
                self.guest = None;
                self.clear_active_guest_fields();
                if self.visit.phase == VisitSessionPhase::Visiting {
                    self.visit.phase = VisitSessionPhase::Idle;
                    effects.push(DaemonEffect::visit(VisitCommand::Leave));
                }
                effects.push(DaemonEffect::BroadcastSnapshot);
            }
        }

        effects
    }

    /// Process a [`GlobalInputEvent`] from `kurocat-input` (`evdev` + `xkbcommon`).
    pub fn on_input_event(&mut self, event: GlobalInputEvent) -> Vec<DaemonEffect> {
        let mut effects = Vec::new();

        match event {
            GlobalInputEvent::PauseHotkeyTriggered => {
                if self.pet.toggle_paused() {
                    self.held_mouse_buttons.clear();
                }
                if self.effective_visible() {
                    effects.push(self.update_main_scene_effect());
                }
                self.sync_open_context_menu(&mut effects);
                effects.push(DaemonEffect::BroadcastSnapshot);
            }
            GlobalInputEvent::ExpressionHotkeyTriggered(slot) => {
                if let Some(expr) = map_expression_slot(slot) {
                    self.pet.set_expression(expr);
                    if self.effective_visible() {
                        effects.push(self.update_main_scene_effect());
                    }
                    self.sync_open_context_menu(&mut effects);
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            GlobalInputEvent::KeyDown {
                key_id,
                is_left_hand,
            } => {
                if !self.pet.paused {
                    let trimmed = key_id.trim();
                    let was_new = !trimmed.is_empty() && !self.pet.pressed_keys.contains(trimmed);
                    let paw = if is_left_hand {
                        PawSide::Left
                    } else {
                        PawSide::Right
                    };
                    self.pet.on_key_down(trimmed, Some(paw));

                    if was_new {
                        effects.push(DaemonEffect::PlaySound(SoundCue::TypingTap));
                        if self.visit.phase == VisitSessionPhase::Visiting
                            && self.key_pulse_cooldown_secs <= 0.0
                        {
                            self.key_pulse_cooldown_secs = OUTBOUND_KEY_PULSE_COOLDOWN_SECS;
                            let zone = classify_visit_key_zone(trimmed, is_left_hand);
                            effects.push(DaemonEffect::visit(VisitCommand::SendKeyPulse { zone }));
                        }
                        if self.effective_visible() {
                            effects.push(self.update_main_scene_effect());
                        }
                    }
                }
            }
            GlobalInputEvent::KeyUp { key_id } => {
                let had = self.pet.pressed_keys.contains(key_id.trim());
                self.pet.on_key_up(&key_id);
                if had && self.effective_visible() {
                    effects.push(self.update_main_scene_effect());
                }
            }
            GlobalInputEvent::MouseMove { dx, dy } => {
                if !self.pet.paused
                    && dx.is_finite()
                    && dy.is_finite()
                    && (dx.abs() > f32::EPSILON || dy.abs() > f32::EPSILON)
                {
                    let (mon_w, mon_h) = self.output_logical_size.unwrap_or((1920, 1080));
                    let nx =
                        (self.virtual_cursor[0] + dx / (mon_w.max(320) as f32)).clamp(0.0, 1.0);
                    let ny =
                        (self.virtual_cursor[1] + dy / (mon_h.max(240) as f32)).clamp(0.0, 1.0);
                    self.virtual_cursor = [nx, ny];
                    self.pet.on_mouse_move(nx, ny);
                    if self.effective_visible() {
                        effects.push(self.update_main_scene_effect());
                    }
                }
            }
            GlobalInputEvent::MouseButton {
                button,
                pressed: true,
            } => {
                if !self.pet.paused {
                    self.held_mouse_buttons.insert(button);
                    self.pet.set_mouse_button_held(true);
                    self.pet.on_mouse_click();
                    effects.push(DaemonEffect::PlaySound(SoundCue::MouseClick));
                    if self.effective_visible() {
                        effects.push(self.update_main_scene_effect());
                    }
                }
            }
            GlobalInputEvent::MouseButton {
                button,
                pressed: false,
            } => {
                self.held_mouse_buttons.remove(&button);
                self.pet
                    .set_mouse_button_held(!self.held_mouse_buttons.is_empty());
            }
        }

        effects
    }

    /// Process a [`TrayAction`] dispatched by the D-Bus StatusNotifierItem tray.
    pub fn on_tray_action(&mut self, action: TrayAction) -> Vec<DaemonEffect> {
        let mut effects = match action {
            TrayAction::OpenPanel => vec![DaemonEffect::open_panel()],
            TrayAction::TogglePetVisible => self.on_panel_command(PanelCommand::SetPetVisible {
                visible: !self.pet_visible,
            }),
            TrayAction::ToggleMuted => self.on_panel_command(PanelCommand::SetSoundConfig {
                sound_enabled: self.settings.sound_enabled,
                typing_sound_enabled: self.settings.typing_sound_enabled,
                idle_purr_enabled: self.settings.idle_purr_enabled,
                sound_muted: !self.settings.sound_muted,
                sound_volume: self.settings.sound_volume,
            }),
            TrayAction::TogglePaused => self.on_panel_command(PanelCommand::SetPaused {
                paused: !self.pet.paused,
            }),
            TrayAction::ToggleClickThroughLock => {
                self.on_panel_command(PanelCommand::SetClickThroughLocked {
                    locked: !self.settings.click_through_locked,
                })
            }
            TrayAction::ToggleAlwaysOnTop => {
                self.settings.always_on_top = !self.settings.always_on_top;
                vec![
                    DaemonEffect::shell(ShellCommand::ApplyLayerPolicy {
                        always_on_top: self.settings.always_on_top,
                        yield_on_fullscreen: self.settings.yield_on_fullscreen,
                        dock_mode: Some(self.visit.dock_mode),
                        main_priority_on_top: true,
                    }),
                    DaemonEffect::SaveSettings,
                    DaemonEffect::BroadcastSnapshot,
                ]
            }
            TrayAction::CycleBreed => self.on_panel_command(PanelCommand::SetBreed {
                breed: next_breed_id(&self.settings.cat_breed).to_string(),
            }),
            TrayAction::SetBreed(breed) => self.on_panel_command(PanelCommand::SetBreed {
                breed: breed.to_string(),
            }),
            TrayAction::CycleExpression => self.on_panel_command(PanelCommand::SetExpression {
                expression: self.pet.expression.next(),
            }),
            TrayAction::SetExpression(expression) => {
                self.on_panel_command(PanelCommand::SetExpression { expression })
            }
            TrayAction::ResetPosition => self.reset_position(),
            TrayAction::Quit => vec![DaemonEffect::Shutdown],
        };
        self.sync_open_context_menu(&mut effects);
        effects
    }

    /// Process a raw [`PanelToDaemon`] IPC message from `PanelIpcServer`.
    pub fn on_panel_message(&mut self, msg: PanelToDaemon) -> Vec<DaemonEffect> {
        match msg {
            PanelToDaemon::Command(cmd) => self.on_panel_command(cmd),
            PanelToDaemon::RequestSnapshot => vec![DaemonEffect::BroadcastSnapshot],
            PanelToDaemon::PanelResized { width, height } => {
                self.on_panel_command(PanelCommand::SetMenuGeometry {
                    width: Some(width),
                    height: Some(height),
                    pinned: self.settings.menu_pinned,
                })
            }
            PanelToDaemon::SetPinned(pinned) => {
                self.on_panel_command(PanelCommand::SetMenuGeometry {
                    width: self.settings.menu_width,
                    height: self.settings.menu_height,
                    pinned,
                })
            }
            PanelToDaemon::ResetPosition => self.reset_position(),
            PanelToDaemon::SetDoorPolicy(policy) => self.set_door_policy(policy),
            PanelToDaemon::FlushPendingSaves => {
                self.on_panel_command(PanelCommand::FlushPendingSaves)
            }
        }
    }

    /// Process a [`PanelCommand`] from the `--panel` `Panel Process` or tray toggles.
    pub fn on_panel_command(&mut self, cmd: PanelCommand) -> Vec<DaemonEffect> {
        let mut effects = Vec::new();

        match cmd {
            PanelCommand::GetSnapshot => {
                effects.push(DaemonEffect::BroadcastSnapshot);
            }
            PanelCommand::UpdateSettings { settings } => {
                let mut next = (*settings).normalized();
                // Preserve daemon-managed Visit metadata keys if omitted by caller while honoring
                // all unknown Phase 2 fields and explicit extra mutations (such as visitDoorPolicy).
                for key in [
                    EXTRA_KEY_VISIT_FRIENDS,
                    EXTRA_KEY_VISIT_NICK,
                    EXTRA_KEY_VISIT_DOCK_MODE,
                    EXTRA_KEY_VISIT_PROP,
                    EXTRA_KEY_VISIT_TOKEN,
                    EXTRA_KEY_HIDE_ON_NIRI_OVERVIEW,
                    EXTRA_KEY_NIRI_HIDE_APP_IDS,
                    EXTRA_KEY_TAIL_KEY_MODE,
                    EXTRA_KEY_TAIL_KEY_IDS,
                    EXTRA_KEY_PLUSH_FUR_3D,
                ] {
                    if !next.extra.contains_key(key) {
                        if let Some(existing) = self.settings.extra.get(key) {
                            next.extra.insert(key.to_string(), existing.clone());
                        }
                    }
                }

                let prev = self.settings.clone();
                let prev_appearance = self.local_visit_appearance();
                let next_door_policy = DoorPolicy::from_settings(&next);
                let position_was_reset = prev.x.is_some() && next.x.is_none() && next.y.is_none();

                self.settings = next;
                self.pet.apply_profile(&self.settings);

                if (prev.scale - self.settings.scale).abs() > f64::EPSILON {
                    let (lw, lh) = scaled_logical_size(
                        DEFAULT_LOGICAL_WIDTH,
                        DEFAULT_LOGICAL_HEIGHT,
                        self.settings.scale,
                    );
                    effects.push(DaemonEffect::shell(ShellCommand::SetLogicalSize {
                        surface: SurfaceId::Main,
                        width: lw,
                        height: lh,
                    }));
                    if self.guest.is_some() {
                        effects.push(DaemonEffect::shell(ShellCommand::SetLogicalSize {
                            surface: SurfaceId::VisitGuest,
                            width: lw,
                            height: lh,
                        }));
                    }
                }

                if position_was_reset {
                    if let Some((mon_w, mon_h)) = self.output_logical_size {
                        let (lw, lh) = scaled_logical_size(
                            DEFAULT_LOGICAL_WIDTH,
                            DEFAULT_LOGICAL_HEIGHT,
                            self.settings.scale,
                        );
                        let (bx, by) = default_bottom_right_logical(
                            lw,
                            lh,
                            mon_w,
                            mon_h,
                            DEFAULT_BOTTOM_RIGHT_PADDING.0,
                            DEFAULT_BOTTOM_RIGHT_PADDING.1,
                        );
                        effects.push(DaemonEffect::shell(ShellCommand::SetPosition {
                            surface: SurfaceId::Main,
                            x: bx,
                            y: by,
                        }));
                    }
                } else if let (Some(nx), Some(ny)) = (self.settings.x, self.settings.y) {
                    if (prev.x, prev.y) != (Some(nx), Some(ny)) && !should_recover_origin(nx, ny) {
                        effects.push(DaemonEffect::shell(ShellCommand::SetPosition {
                            surface: SurfaceId::Main,
                            x: nx,
                            y: ny,
                        }));
                    }
                }

                if prev.display_id != self.settings.display_id {
                    effects.push(DaemonEffect::shell(ShellCommand::SetOutputAffinity {
                        display_id: self.settings.display_id.clone(),
                    }));
                }

                if prev.always_on_top != self.settings.always_on_top
                    || prev.yield_on_fullscreen != self.settings.yield_on_fullscreen
                {
                    effects.push(DaemonEffect::shell(ShellCommand::ApplyLayerPolicy {
                        always_on_top: self.settings.always_on_top,
                        yield_on_fullscreen: self.settings.yield_on_fullscreen,
                        dock_mode: Some(self.visit.dock_mode),
                        main_priority_on_top: true,
                    }));
                }

                if prev.click_through_locked != self.settings.click_through_locked {
                    effects.push(DaemonEffect::shell(ShellCommand::SetClickThroughLocked {
                        locked: self.settings.click_through_locked,
                    }));
                }

                if prev.pause_hotkey != self.settings.pause_hotkey {
                    effects.push(DaemonEffect::SetPauseHotkey(
                        self.settings.pause_hotkey.clone(),
                    ));
                }
                if prev.expression_hotkeys != self.settings.expression_hotkeys {
                    effects.push(DaemonEffect::SetExpressionHotkeys(
                        self.settings.expression_hotkeys,
                    ));
                }

                let next_audio = AudioConfig::from_profile(&self.settings);
                if AudioConfig::from_profile(&prev) != next_audio {
                    effects.push(DaemonEffect::SyncAudioConfig(next_audio));
                }

                if !self.settings.hover_fade_enabled() {
                    self.main_hover_opacity_factor = 1.0;
                    self.guest_hover_opacity_factor = 1.0;
                }

                if prev.autostart_enabled() != self.settings.autostart_enabled() {
                    effects.push(DaemonEffect::SyncAutostart(
                        self.settings.autostart_enabled(),
                    ));
                }

                if prev.visit_guest_show_typing != self.settings.visit_guest_show_typing {
                    if let Some(guest) = &mut self.guest {
                        guest.set_show_guest_typing(self.settings.visit_guest_show_typing);
                    }
                }

                if prev.cat_breed != self.settings.cat_breed {
                    effects.push(DaemonEffect::visit(VisitCommand::UpdateProfile {
                        nick: self.visit.my_nick.clone(),
                        breed: self.settings.cat_breed.clone(),
                    }));
                }

                if next_door_policy != self.door_policy {
                    self.door_policy = next_door_policy;
                    effects.push(DaemonEffect::visit(VisitCommand::UpdateDoorPolicy {
                        policy: door_policy_to_wire(next_door_policy),
                        friend_uids: self.friend_uids(),
                    }));
                }

                let next_render_mode = self.settings.render_mode_enum();
                if prev.render_mode_enum() != next_render_mode {
                    self.active_render_mode = next_render_mode;
                    if next_render_mode == RenderMode::TwoD {
                        self.render_fallback_notice = None;
                    }
                    effects.push(DaemonEffect::SetRenderMode(next_render_mode));
                }

                if self.visit.phase == VisitSessionPhase::Visiting {
                    let next_appearance = self.local_visit_appearance();
                    if prev_appearance != next_appearance {
                        effects.push(DaemonEffect::visit(VisitCommand::SendSkin {
                            appearance: next_appearance,
                        }));
                    }
                }

                let vis_transitioned = self.sync_compositor_visibility(&mut effects);
                if !vis_transitioned && self.effective_visible() {
                    effects.push(self.update_main_scene_effect());
                    if let Some(guest_ref) = &self.guest {
                        let guest_scene = self.build_guest_scene(guest_ref);
                        effects.push(DaemonEffect::shell(ShellCommand::UpdateScene {
                            surface: SurfaceId::VisitGuest,
                            scene: Box::new(guest_scene),
                        }));
                    }
                }
                effects.push(DaemonEffect::SaveSettings);
                effects.push(DaemonEffect::BroadcastSnapshot);
            }
            PanelCommand::SetOutputAffinity { display_id } => {
                let normalized = normalize_display_id(display_id.as_deref());
                if self.settings.display_id != normalized {
                    self.settings.display_id = normalized.clone();
                    effects.push(DaemonEffect::shell(ShellCommand::SetOutputAffinity {
                        display_id: normalized,
                    }));
                    self.sync_compositor_visibility(&mut effects);
                    effects.push(DaemonEffect::SaveSettings);
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            PanelCommand::SetNiriAwarenessConfig {
                hide_on_overview,
                hide_app_ids,
            } => {
                let normalized_ids = normalize_niri_hide_app_ids(hide_app_ids);
                if self.settings.hide_on_niri_overview() != hide_on_overview
                    || self.settings.niri_hide_app_ids() != normalized_ids
                {
                    self.settings.set_hide_on_niri_overview(hide_on_overview);
                    self.settings.set_niri_hide_app_ids(normalized_ids);
                    self.sync_compositor_visibility(&mut effects);
                    effects.push(DaemonEffect::SaveSettings);
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            PanelCommand::SetBreed { breed } => {
                let clean = breed.trim();
                if !clean.is_empty() && self.settings.cat_breed != clean {
                    self.settings.cat_breed = clean.to_string();
                    self.pet.apply_profile(&self.settings);
                    effects.push(DaemonEffect::visit(VisitCommand::UpdateProfile {
                        nick: self.visit.my_nick.clone(),
                        breed: self.settings.cat_breed.clone(),
                    }));
                    if self.visit.phase == VisitSessionPhase::Visiting {
                        effects.push(DaemonEffect::visit(VisitCommand::SendSkin {
                            appearance: self.local_visit_appearance(),
                        }));
                    }
                    if self.effective_visible() {
                        effects.push(self.update_main_scene_effect());
                    }
                    effects.push(DaemonEffect::SaveSettings);
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            PanelCommand::SetScale { scale } => {
                let clamped = normalize_scale(scale);
                if (self.settings.scale - clamped).abs() > f64::EPSILON {
                    self.settings.scale = clamped;
                    self.pet.apply_profile(&self.settings);
                    let (lw, lh) =
                        scaled_logical_size(DEFAULT_LOGICAL_WIDTH, DEFAULT_LOGICAL_HEIGHT, clamped);
                    effects.push(DaemonEffect::shell(ShellCommand::SetLogicalSize {
                        surface: SurfaceId::Main,
                        width: lw,
                        height: lh,
                    }));
                    if self.guest.is_some() {
                        effects.push(DaemonEffect::shell(ShellCommand::SetLogicalSize {
                            surface: SurfaceId::VisitGuest,
                            width: lw,
                            height: lh,
                        }));
                    }
                    if self.effective_visible() {
                        effects.push(self.update_main_scene_effect());
                    }
                    effects.push(DaemonEffect::SaveSettingsDebounced);
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            PanelCommand::SetOpacity { opacity } => {
                let clamped = normalize_opacity(opacity);
                if (self.settings.opacity - clamped).abs() > f64::EPSILON {
                    self.settings.opacity = clamped;
                    self.pet.apply_profile(&self.settings);
                    if self.effective_visible() {
                        effects.push(self.update_main_scene_effect());
                        if let Some(guest_ref) = &self.guest {
                            let guest_scene = self.build_guest_scene(guest_ref);
                            effects.push(DaemonEffect::shell(ShellCommand::UpdateScene {
                                surface: SurfaceId::VisitGuest,
                                scene: Box::new(guest_scene),
                            }));
                        }
                    }
                    effects.push(DaemonEffect::SaveSettingsDebounced);
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            PanelCommand::SetPaused { paused } => {
                if self.pet.paused != paused {
                    if paused {
                        self.held_mouse_buttons.clear();
                    }
                    self.pet.set_paused(paused);
                    if self.effective_visible() {
                        effects.push(self.update_main_scene_effect());
                    }
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            PanelCommand::SetClickThroughLocked { locked } => {
                if self.settings.click_through_locked != locked {
                    self.settings.click_through_locked = locked;
                    effects.push(DaemonEffect::shell(ShellCommand::SetClickThroughLocked {
                        locked,
                    }));
                    effects.push(DaemonEffect::SaveSettings);
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            PanelCommand::SetSoundConfig {
                sound_enabled,
                typing_sound_enabled,
                idle_purr_enabled,
                sound_muted,
                sound_volume,
            } => {
                let discrete_toggle_changed = self.settings.sound_enabled != sound_enabled
                    || self.settings.typing_sound_enabled != typing_sound_enabled
                    || self.settings.idle_purr_enabled != idle_purr_enabled
                    || self.settings.sound_muted != sound_muted;
                self.settings.sound_enabled = sound_enabled;
                self.settings.typing_sound_enabled = typing_sound_enabled;
                self.settings.idle_purr_enabled = idle_purr_enabled;
                self.settings.sound_muted = sound_muted;
                self.settings.sound_volume = normalize_sound_volume(sound_volume);
                effects.push(DaemonEffect::SyncAudioConfig(AudioConfig::from_profile(
                    &self.settings,
                )));
                effects.push(if discrete_toggle_changed {
                    DaemonEffect::SaveSettings
                } else {
                    DaemonEffect::SaveSettingsDebounced
                });
                effects.push(DaemonEffect::BroadcastSnapshot);
            }
            PanelCommand::SetPauseHotkey { hotkey } => {
                let clean = hotkey.trim().to_string();
                if self.settings.pause_hotkey != clean {
                    self.settings.pause_hotkey = clean.clone();
                    effects.push(DaemonEffect::SetPauseHotkey(clean));
                    effects.push(DaemonEffect::SaveSettings);
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            PanelCommand::SetMenuGeometry {
                width,
                height,
                pinned,
            } => {
                let next_w = width
                    .and_then(|w| normalize_menu_width(Some(w)))
                    .or(self.settings.menu_width);
                let next_h = height
                    .and_then(|h| normalize_menu_height(Some(h)))
                    .or(self.settings.menu_height);
                if self.settings.menu_width != next_w
                    || self.settings.menu_height != next_h
                    || self.settings.menu_pinned != pinned
                {
                    let pin_toggled = self.settings.menu_pinned != pinned;
                    self.settings.menu_width = next_w;
                    self.settings.menu_height = next_h;
                    self.settings.menu_pinned = pinned;
                    effects.push(if pin_toggled {
                        DaemonEffect::SaveSettings
                    } else {
                        DaemonEffect::SaveSettingsDebounced
                    });
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            PanelCommand::SetVisitGuestShowTyping { enabled } => {
                if self.settings.visit_guest_show_typing != enabled {
                    self.settings.visit_guest_show_typing = enabled;
                    if let Some(guest) = &mut self.guest {
                        guest.set_show_guest_typing(enabled);
                    }
                    if self.effective_visible() {
                        if let Some(guest_ref) = &self.guest {
                            let scene = self.build_guest_scene(guest_ref);
                            effects.push(DaemonEffect::shell(ShellCommand::UpdateScene {
                                surface: SurfaceId::VisitGuest,
                                scene: Box::new(scene),
                            }));
                        }
                    }
                    effects.push(DaemonEffect::SaveSettings);
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            PanelCommand::SetHoverFadeMode { enabled } => {
                if self.settings.hover_fade_enabled() != enabled {
                    self.settings.set_hover_fade_enabled(enabled);
                    if !enabled {
                        self.main_hover_opacity_factor = 1.0;
                        self.guest_hover_opacity_factor = 1.0;
                    }
                    if self.effective_visible() {
                        effects.push(self.update_main_scene_effect());
                        if let Some(fx) = self.update_guest_scene_effect() {
                            effects.push(fx);
                        }
                    }
                    effects.push(DaemonEffect::SaveSettings);
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            PanelCommand::SetAutostart { enabled } => {
                if self.settings.autostart_enabled() != enabled {
                    self.settings.set_autostart_enabled(enabled);
                    effects.push(DaemonEffect::SyncAutostart(enabled));
                    effects.push(DaemonEffect::SaveSettings);
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            PanelCommand::SetKeyboardOrientation { orientation } => {
                if self.settings.keyboard_orientation_mode() != orientation
                    || self.settings.keyboard_orientation != orientation.as_wire_str()
                {
                    self.settings.set_keyboard_orientation_mode(orientation);
                    self.pet.apply_profile(&self.settings);
                    if self.effective_visible() {
                        effects.push(self.update_main_scene_effect());
                        if let Some(fx) = self.update_guest_scene_effect() {
                            effects.push(fx);
                        }
                    }
                    effects.push(DaemonEffect::SaveSettings);
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            PanelCommand::SetRenderMode { mode } => {
                if self.settings.render_mode_enum() != mode
                    || self.settings.render_mode != mode.as_wire_str()
                    || self.active_render_mode != mode
                    || (mode == RenderMode::ThreeD && self.render_fallback_notice.is_some())
                {
                    self.settings.set_render_mode_enum(mode);
                    self.active_render_mode = mode;
                    if mode == RenderMode::TwoD {
                        self.render_fallback_notice = None;
                    }
                    effects.push(DaemonEffect::SetRenderMode(mode));
                    if self.visit.phase == VisitSessionPhase::Visiting {
                        effects.push(DaemonEffect::visit(VisitCommand::SendSkin {
                            appearance: self.local_visit_appearance(),
                        }));
                    }
                    if self.effective_visible() {
                        effects.push(self.update_main_scene_effect());
                        if let Some(fx) = self.update_guest_scene_effect() {
                            effects.push(fx);
                        }
                    }
                    effects.push(DaemonEffect::SaveSettings);
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            PanelCommand::SetPlushFur3d { enabled } => {
                let explicit_matches = self
                    .settings
                    .extra
                    .get(EXTRA_KEY_PLUSH_FUR_3D)
                    .and_then(Value::as_bool)
                    == Some(enabled);
                if self.settings.plush_fur_3d_enabled() != enabled || !explicit_matches {
                    self.settings.set_plush_fur_3d_enabled(enabled);
                    if self.effective_visible() {
                        effects.push(self.update_main_scene_effect());
                        if let Some(fx) = self.update_guest_scene_effect() {
                            effects.push(fx);
                        }
                    }
                    effects.push(DaemonEffect::SaveSettings);
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            PanelCommand::SetTailKeyMode { mode } => {
                let explicit_matches = self
                    .settings
                    .extra
                    .get(EXTRA_KEY_TAIL_KEY_MODE)
                    .and_then(Value::as_str)
                    == Some(mode.as_wire_str());
                if self.settings.tail_key_mode() != mode || !explicit_matches {
                    self.settings.set_tail_key_mode(mode);
                    self.pet.apply_profile(&self.settings);
                    if self.effective_visible() {
                        effects.push(self.update_main_scene_effect());
                    }
                    effects.push(DaemonEffect::SaveSettings);
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            PanelCommand::SetPetVisible { visible } => {
                if self.pet_visible != visible {
                    let prev_effective = self.effective_visible();
                    self.pet_visible = visible;
                    if !visible {
                        self.main_hovered = false;
                        self.guest_hovered = false;
                        self.main_hover_opacity_factor = 1.0;
                        self.guest_hover_opacity_factor = 1.0;
                    }
                    self.emit_effective_visibility_transition(prev_effective, &mut effects);
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            PanelCommand::OpenInlineChat { guest } => {
                let target_surface = if guest && self.guest.is_some() {
                    SurfaceId::VisitGuest
                } else {
                    SurfaceId::Main
                };
                if !self.pet_visible {
                    let prev_effective = self.effective_visible();
                    self.pet_visible = true;
                    self.emit_effective_visibility_transition(prev_effective, &mut effects);
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
                if self.effective_visible() {
                    if self.active_context_menu.take().is_some() {
                        effects.push(DaemonEffect::shell(ShellCommand::CloseContextMenu));
                    }
                    self.active_inline_chat = Some(target_surface);
                    effects.push(DaemonEffect::shell(ShellCommand::SetInlineChat {
                        surface: target_surface,
                        active: true,
                    }));
                }
            }
            PanelCommand::SetExpression { expression } => {
                self.pet.set_expression(expression);
                if self.effective_visible() {
                    effects.push(self.update_main_scene_effect());
                }
                effects.push(DaemonEffect::BroadcastSnapshot);
            }
            PanelCommand::EquipWardrobeSlot { slot, item_id } => {
                if self.wardrobe.equip_slot(slot, item_id) {
                    if self.visit.phase == VisitSessionPhase::Visiting {
                        effects.push(DaemonEffect::visit(VisitCommand::SendSkin {
                            appearance: self.local_visit_appearance(),
                        }));
                    }
                    if self.effective_visible() {
                        effects.push(self.update_main_scene_effect());
                    }
                    effects.push(DaemonEffect::SaveWardrobe);
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            PanelCommand::SetWardrobeHeadset { enabled } => {
                if self.wardrobe.set_headset_enabled(enabled) {
                    if self.visit.phase == VisitSessionPhase::Visiting {
                        effects.push(DaemonEffect::visit(VisitCommand::SendSkin {
                            appearance: self.local_visit_appearance(),
                        }));
                    }
                    if self.effective_visible() {
                        effects.push(self.update_main_scene_effect());
                    }
                    effects.push(DaemonEffect::SaveWardrobe);
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            PanelCommand::SetWardrobeSlotColor {
                slot,
                color,
                accent,
            } => {
                if self
                    .wardrobe
                    .set_slot_color(slot, &color, accent.as_deref())
                {
                    if self.visit.phase == VisitSessionPhase::Visiting {
                        effects.push(DaemonEffect::visit(VisitCommand::SendSkin {
                            appearance: self.local_visit_appearance(),
                        }));
                    }
                    if self.effective_visible() {
                        effects.push(self.update_main_scene_effect());
                    }
                    effects.push(DaemonEffect::SaveWardrobe);
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            PanelCommand::SetWardrobeTransform { slot, transform } => {
                if self.wardrobe.set_slot_transform(slot, transform) {
                    if self.visit.phase == VisitSessionPhase::Visiting {
                        effects.push(DaemonEffect::visit(VisitCommand::SendSkin {
                            appearance: self.local_visit_appearance(),
                        }));
                    }
                    if self.effective_visible() {
                        effects.push(self.update_main_scene_effect());
                    }
                    effects.push(DaemonEffect::SaveWardrobeDebounced);
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            PanelCommand::ResetWardrobeSlot { slot } => {
                if self.wardrobe.reset_slot(slot) {
                    if self.visit.phase == VisitSessionPhase::Visiting {
                        effects.push(DaemonEffect::visit(VisitCommand::SendSkin {
                            appearance: self.local_visit_appearance(),
                        }));
                    }
                    if self.effective_visible() {
                        effects.push(self.update_main_scene_effect());
                    }
                    effects.push(DaemonEffect::SaveWardrobe);
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            PanelCommand::ImportWardrobeGlb { path, slot, name } => {
                let normalized_path = normalize_local_glb_path(&path);
                if normalized_path.is_empty() {
                    self.wardrobe_notice =
                        Some("导入失败：文件路径为空 · Empty .glb file path".to_string());
                    effects.push(DaemonEffect::BroadcastSnapshot);
                    return effects;
                }
                let file_path = PathBuf::from(&normalized_path);
                let glb_bytes = match read_validated_local_glb_bytes(&file_path) {
                    Ok(bytes) => bytes,
                    Err(err) => {
                        self.wardrobe_notice = Some(err.user_notice());
                        effects.push(DaemonEffect::BroadcastSnapshot);
                        return effects;
                    }
                };

                #[cfg(feature = "renderer-3d")]
                if let Err(mesh_err) = kurocat_render::load_rigid_glb_for_slot(&glb_bytes, slot) {
                    self.wardrobe_notice = Some(format!(
                        "导入失败：.glb 3D 网格无法加载 ({mesh_err}) · Failed validating rigid .glb mesh"
                    ));
                    effects.push(DaemonEffect::BroadcastSnapshot);
                    return effects;
                }

                let prev_appearance = self.local_visit_appearance();
                let target_dir = self.profile_dir.clone().unwrap_or_else(default_profile_dir);
                let stem_hint = file_path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "model".to_string());

                match import_glb_bytes_accessory(
                    &target_dir,
                    &glb_bytes,
                    &stem_hint,
                    slot,
                    name.as_deref(),
                    &mut self.wardrobe,
                ) {
                    Ok(imported) => {
                        self.wardrobe_notice = Some(format!(
                            "✓ 已导入并佩戴 3D 饰品「{}」({} · {})",
                            imported.name,
                            slot.name_zh(),
                            slot.as_wire_str()
                        ));
                        if self.visit.phase == VisitSessionPhase::Visiting {
                            let next_appearance = self.local_visit_appearance();
                            if prev_appearance != next_appearance {
                                effects.push(DaemonEffect::visit(VisitCommand::SendSkin {
                                    appearance: next_appearance,
                                }));
                            }
                        }
                        if self.effective_visible() {
                            effects.push(self.update_main_scene_effect());
                        }
                        effects.push(DaemonEffect::SaveWardrobe);
                        effects.push(DaemonEffect::BroadcastSnapshot);
                    }
                    Err(err) => {
                        self.wardrobe_notice = Some(err.user_notice());
                        effects.push(DaemonEffect::BroadcastSnapshot);
                    }
                }
            }
            PanelCommand::ImportWardrobeSticker { path, slot, name } => {
                let normalized_path = normalize_local_asset_path(&path);
                if normalized_path.is_empty() {
                    self.wardrobe_notice =
                        Some("导入失败：文件路径为空 · Empty sticker file path".to_string());
                    effects.push(DaemonEffect::BroadcastSnapshot);
                    return effects;
                }
                let file_path = PathBuf::from(&normalized_path);
                let sticker_bytes = match read_validated_local_sticker_bytes(&file_path) {
                    Ok(bytes) => bytes,
                    Err(err) => {
                        self.wardrobe_notice = Some(err.user_notice());
                        effects.push(DaemonEffect::BroadcastSnapshot);
                        return effects;
                    }
                };

                let prev_appearance = self.local_visit_appearance();
                let target_dir = self.profile_dir.clone().unwrap_or_else(default_profile_dir);
                let stem_hint = file_path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "sticker".to_string());

                match import_sticker_bytes_accessory(
                    &target_dir,
                    &sticker_bytes,
                    &stem_hint,
                    slot,
                    name.as_deref(),
                    &mut self.wardrobe,
                ) {
                    Ok(imported) => {
                        self.wardrobe_notice = Some(format!(
                            "✓ 已导入并佩戴 2D/3D 贴纸饰品「{}」({} · {})",
                            imported.name,
                            slot.name_zh(),
                            slot.as_wire_str()
                        ));
                        if self.visit.phase == VisitSessionPhase::Visiting {
                            let next_appearance = self.local_visit_appearance();
                            if prev_appearance != next_appearance {
                                effects.push(DaemonEffect::visit(VisitCommand::SendSkin {
                                    appearance: next_appearance,
                                }));
                            }
                        }
                        if self.effective_visible() {
                            effects.push(self.update_main_scene_effect());
                        }
                        effects.push(DaemonEffect::SaveWardrobe);
                        effects.push(DaemonEffect::BroadcastSnapshot);
                    }
                    Err(err) => {
                        self.wardrobe_notice = Some(err.user_notice());
                        effects.push(DaemonEffect::BroadcastSnapshot);
                    }
                }
            }
            PanelCommand::RemoveWardrobeAccessory { item_id } => {
                let target_dir = self.profile_dir.clone().unwrap_or_else(default_profile_dir);
                match remove_imported_accessory(&target_dir, &item_id, &mut self.wardrobe) {
                    Ok(true) => {
                        self.wardrobe_notice =
                            Some("已移除自定义饰品 · Removed imported accessory".to_string());
                        if self.visit.phase == VisitSessionPhase::Visiting {
                            effects.push(DaemonEffect::visit(VisitCommand::SendSkin {
                                appearance: self.local_visit_appearance(),
                            }));
                        }
                        if self.effective_visible() {
                            effects.push(self.update_main_scene_effect());
                        }
                        effects.push(DaemonEffect::SaveWardrobe);
                        effects.push(DaemonEffect::BroadcastSnapshot);
                    }
                    Ok(false) => {}
                    Err(err) => {
                        self.wardrobe_notice = Some(err.user_notice());
                        effects.push(DaemonEffect::BroadcastSnapshot);
                    }
                }
            }
            PanelCommand::VisitConnect => {
                effects.push(DaemonEffect::visit(VisitCommand::Connect));
            }
            PanelCommand::VisitDisconnect => {
                if self.guest.take().is_some() {
                    effects.push(DaemonEffect::shell(ShellCommand::DetachGuest));
                }
                self.clear_active_guest_fields();
                self.pending_incoming_knock = None;
                self.outgoing_knock_target = None;
                self.visit.incoming_knock_from = None;
                self.visit.pending_friend_requests.clear();
                self.visit.phase = VisitSessionPhase::Idle;
                effects.push(DaemonEffect::visit(VisitCommand::Disconnect));
                effects.push(DaemonEffect::BroadcastSnapshot);
            }
            PanelCommand::VisitUpdateNick { nick } => {
                let clean: String = nick.trim().chars().take(16).collect();
                if !clean.is_empty() && self.visit.my_nick != clean {
                    self.visit.my_nick = clean.clone();
                    self.settings
                        .extra
                        .insert(EXTRA_KEY_VISIT_NICK.to_string(), Value::String(clean));
                    effects.push(DaemonEffect::visit(VisitCommand::UpdateProfile {
                        nick: self.visit.my_nick.clone(),
                        breed: self.settings.cat_breed.clone(),
                    }));
                    effects.push(DaemonEffect::SaveSettings);
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            PanelCommand::VisitKnock { target_uid } => {
                if let Some(clean_target) = normalize_visit_uid(&target_uid) {
                    if self.visit.connection == VisitConnectionState::Offline {
                        effects.push(DaemonEffect::visit(VisitCommand::Connect));
                    }
                    self.outgoing_knock_target = Some(clean_target.clone());
                    self.visit.phase = VisitSessionPhase::OutgoingKnock;
                    self.visit.notice = Some(format!("正在敲 {clean_target} 的门…"));
                    effects.push(DaemonEffect::visit(VisitCommand::Knock {
                        target_uid: clean_target,
                        mode: VisitHubMode::Desk,
                        appearance: Some(self.local_visit_appearance()),
                    }));
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            PanelCommand::VisitCancelKnock => {
                if let Some(target_uid) = self.outgoing_knock_target.take() {
                    effects.push(DaemonEffect::visit(VisitCommand::CancelKnock {
                        target_uid,
                    }));
                }
                if self.visit.phase == VisitSessionPhase::OutgoingKnock {
                    self.visit.phase = VisitSessionPhase::Idle;
                    self.visit.notice = None;
                }
                effects.push(DaemonEffect::BroadcastSnapshot);
            }
            PanelCommand::VisitReplyKnock { accept } => {
                if let Some(knock) = self.pending_incoming_knock.take() {
                    self.visit.incoming_knock_from = None;
                    if !accept && self.visit.phase == VisitSessionPhase::IncomingKnock {
                        self.visit.phase = VisitSessionPhase::Idle;
                    }
                    effects.push(DaemonEffect::visit(VisitCommand::ReplyKnock {
                        from_uid: knock.from_uid,
                        accept,
                        mode: knock.mode,
                    }));
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            PanelCommand::VisitLeave => {
                if self.guest.take().is_some() {
                    effects.push(DaemonEffect::shell(ShellCommand::DetachGuest));
                }
                self.clear_active_guest_fields();
                self.visit.phase = VisitSessionPhase::Idle;
                self.visit.notice = None;
                effects.push(DaemonEffect::visit(VisitCommand::Leave));
                effects.push(DaemonEffect::BroadcastSnapshot);
            }
            PanelCommand::VisitSetDockMode { mode } => {
                if self.visit.dock_mode != mode {
                    self.visit.dock_mode = mode;
                    if let Some(guest) = &mut self.guest {
                        guest.dock_mode = mode;
                    }
                    self.settings.extra.insert(
                        EXTRA_KEY_VISIT_DOCK_MODE.to_string(),
                        Value::String(mode.as_wire_str().to_string()),
                    );
                    effects.push(DaemonEffect::shell(ShellCommand::ApplyLayerPolicy {
                        always_on_top: self.settings.always_on_top,
                        yield_on_fullscreen: self.settings.yield_on_fullscreen,
                        dock_mode: Some(mode),
                        main_priority_on_top: true,
                    }));
                    effects.push(DaemonEffect::SaveSettings);
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            PanelCommand::VisitSetProp { prop } => {
                let my_changed = self.visit.my_prop != prop;
                let guest_changed = self
                    .guest
                    .as_ref()
                    .is_some_and(|g| g.prop != prop || self.visit.guest_prop != prop);
                if my_changed || guest_changed {
                    self.visit.my_prop = prop;
                    self.settings.extra.insert(
                        EXTRA_KEY_VISIT_PROP.to_string(),
                        Value::String(prop.as_wire_str().to_string()),
                    );
                    if let Some(guest) = &mut self.guest {
                        self.visit.guest_prop = prop;
                        guest.set_prop(prop);
                    }
                    if guest_changed && self.effective_visible() {
                        if let Some(fx) = self.update_guest_scene_effect() {
                            effects.push(fx);
                        }
                    }
                    if my_changed && self.visit.phase == VisitSessionPhase::Visiting {
                        effects.push(DaemonEffect::visit(VisitCommand::SendProp {
                            prop: VisitWireProp::from(prop),
                            detach: false,
                        }));
                    }
                    effects.push(DaemonEffect::SaveSettings);
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            PanelCommand::VisitSendChat { text } => {
                effects.extend(self.submit_local_chat(&text));
            }
            PanelCommand::VisitSaveFriend { uid, nick, remark } => {
                if self.upsert_saved_friend(&uid, nick, remark, None).is_some() {
                    self.sync_friends_to_extra();
                    let friend_uids = self.friend_uids();
                    effects.push(DaemonEffect::visit(VisitCommand::UpdateDoorPolicy {
                        policy: door_policy_to_wire(self.door_policy),
                        friend_uids: friend_uids.clone(),
                    }));
                    if self.door_policy != DoorPolicy::Closed
                        && self.visit.connection == VisitConnectionState::Offline
                    {
                        effects.push(DaemonEffect::visit(VisitCommand::Connect));
                    }
                    if !friend_uids.is_empty() {
                        effects.push(DaemonEffect::visit(VisitCommand::CheckFriends {
                            uids: friend_uids,
                        }));
                    }
                    effects.push(DaemonEffect::SaveSettings);
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            PanelCommand::VisitSendFriendRequest { target_uid, note } => {
                if let Some(clean_uid) = normalize_visit_uid(&target_uid) {
                    if !clean_uid.eq_ignore_ascii_case(&self.visit.my_uid) {
                        if self.visit.connection == VisitConnectionState::Offline {
                            effects.push(DaemonEffect::visit(VisitCommand::Connect));
                        }
                        let clean_note: String = note.trim().chars().take(24).collect();
                        self.visit.notice = Some(format!("📨 正在向 {clean_uid} 发送好友申请…"));
                        effects.push(DaemonEffect::visit(VisitCommand::SendUidFriendRequest {
                            target_uid: clean_uid,
                            note: clean_note,
                        }));
                        effects.push(DaemonEffect::BroadcastSnapshot);
                    }
                }
            }
            PanelCommand::VisitReplyFriendRequest {
                req_id,
                from_uid,
                accept,
            } => {
                if let Some(clean_uid) = normalize_visit_uid(&from_uid) {
                    let matched_nick = self
                        .visit
                        .pending_friend_requests
                        .iter()
                        .find(|r| r.req_id == req_id || r.from_uid.eq_ignore_ascii_case(&clean_uid))
                        .map(|r| r.from_nick.clone());
                    self.visit.pending_friend_requests.retain(|r| {
                        !(r.req_id == req_id || r.from_uid.eq_ignore_ascii_case(&clean_uid))
                    });

                    if self.visit.connection == VisitConnectionState::Offline {
                        effects.push(DaemonEffect::visit(VisitCommand::Connect));
                    }
                    effects.push(DaemonEffect::visit(VisitCommand::ReplyUidFriendRequest {
                        req_id,
                        from_uid: clean_uid.clone(),
                        accept,
                    }));

                    if accept
                        && self
                            .upsert_saved_friend(&clean_uid, matched_nick, None, None)
                            .is_some()
                    {
                        self.sync_friends_to_extra();
                        let friend_uids = self.friend_uids();
                        effects.push(DaemonEffect::visit(VisitCommand::UpdateDoorPolicy {
                            policy: door_policy_to_wire(self.door_policy),
                            friend_uids: friend_uids.clone(),
                        }));
                        if !friend_uids.is_empty() {
                            effects.push(DaemonEffect::visit(VisitCommand::CheckFriends {
                                uids: friend_uids,
                            }));
                        }
                        effects.push(DaemonEffect::SaveSettings);
                    }
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            PanelCommand::VisitRemoveFriend { uid } => {
                let clean_uid = normalize_visit_uid_input(&uid);
                let before = self.visit.friends.len();
                self.visit
                    .friends
                    .retain(|f| !f.uid.eq_ignore_ascii_case(&clean_uid));
                self.visit
                    .pending_friend_requests
                    .retain(|r| !r.from_uid.eq_ignore_ascii_case(&clean_uid));
                if self.visit.friends.len() != before {
                    self.sync_friends_to_extra();
                    effects.push(DaemonEffect::visit(VisitCommand::RemoveUidFriend {
                        target_uid: clean_uid,
                    }));
                    effects.push(DaemonEffect::visit(VisitCommand::UpdateDoorPolicy {
                        policy: door_policy_to_wire(self.door_policy),
                        friend_uids: self.friend_uids(),
                    }));
                    effects.push(DaemonEffect::SaveSettings);
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            PanelCommand::VisitRefreshFriends => {
                let uids = self.friend_uids();
                if !uids.is_empty() {
                    effects.push(DaemonEffect::visit(VisitCommand::CheckFriends { uids }));
                }
            }
            PanelCommand::FlushPendingSaves => {
                effects.push(DaemonEffect::FlushPendingSaves);
            }
            PanelCommand::QuitDaemon => {
                effects.push(DaemonEffect::Shutdown);
            }
        }

        self.sync_open_context_menu(&mut effects);
        effects
    }

    /// Process a [`VisitEvent`] received from `kurocat-visit` (`wss://*.kurocat.org`).
    pub fn on_visit_event(&mut self, event: VisitEvent) -> Vec<DaemonEffect> {
        let mut effects = Vec::new();

        match event {
            VisitEvent::ConnectionChanged {
                state,
                rtt_ms,
                online_count,
                ..
            } => {
                self.visit.connection = state;
                self.visit.rtt_ms = rtt_ms;
                self.visit.online_count = online_count;
                if state == VisitConnectionState::Offline {
                    self.pending_incoming_knock = None;
                    self.outgoing_knock_target = None;
                    self.visit.incoming_knock_from = None;
                    self.visit.pending_friend_requests.clear();
                    if self.guest.take().is_some() {
                        effects.push(DaemonEffect::shell(ShellCommand::DetachGuest));
                    }
                    self.clear_active_guest_fields();
                    self.visit.phase = VisitSessionPhase::Idle;
                }
                effects.push(DaemonEffect::BroadcastSnapshot);
            }
            VisitEvent::Registered {
                uid,
                reassigned,
                nick,
                online_count,
                ..
            } => {
                self.visit.my_uid = uid.clone();
                self.visit.my_nick = nick;
                self.visit.online_count = online_count;
                self.visit.connection = VisitConnectionState::Online;
                if reassigned {
                    effects.push(DaemonEffect::SaveClientUid(uid));
                }
                let uids = self.friend_uids();
                if !uids.is_empty() {
                    effects.push(DaemonEffect::visit(VisitCommand::CheckFriends { uids }));
                }
                effects.push(DaemonEffect::BroadcastSnapshot);
            }
            VisitEvent::UidRenamed { uid, token } => {
                self.visit.my_uid = uid.clone();
                effects.push(DaemonEffect::SaveClientUid(uid));
                if let Some(tok) = token {
                    self.settings
                        .extra
                        .insert(EXTRA_KEY_VISIT_TOKEN.to_string(), Value::String(tok));
                    effects.push(DaemonEffect::SaveSettings);
                }
                effects.push(DaemonEffect::BroadcastSnapshot);
            }
            VisitEvent::Pong { rtt_ms, .. } => {
                if self.visit.rtt_ms != Some(rtt_ms) {
                    self.visit.rtt_ms = Some(rtt_ms);
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            VisitEvent::FriendsStatus { friends } => {
                let mut nick_persisted = false;
                for item in &mut self.visit.friends {
                    if let Some(status) = friends.get(&item.uid).or_else(|| {
                        friends
                            .iter()
                            .find(|(k, _)| k.eq_ignore_ascii_case(&item.uid))
                            .map(|(_, v)| v)
                    }) {
                        item.online = status.online;
                        if let Some(n) = status
                            .nick
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            if item.nick != n {
                                item.nick = n.to_string();
                                nick_persisted = true;
                            }
                        }
                    }
                }
                if nick_persisted {
                    self.sync_friends_to_extra();
                    effects.push(DaemonEffect::SaveSettings);
                }
                effects.push(DaemonEffect::BroadcastSnapshot);
            }
            VisitEvent::IncomingKnock(knock) => {
                let remark = self
                    .visit
                    .friends
                    .iter()
                    .find(|f| f.uid.eq_ignore_ascii_case(&knock.from_uid))
                    .and_then(|f| f.remark.clone());
                let who = remark.clone().unwrap_or_else(|| knock.from_nick.clone());
                self.pending_incoming_knock = Some(knock.clone());
                self.visit.phase = VisitSessionPhase::IncomingKnock;
                self.visit.incoming_knock_from = Some(VisitFriendSummary {
                    uid: knock.from_uid,
                    nick: knock.from_nick,
                    remark,
                    breed: Some(knock.from_breed),
                    online: true,
                });
                self.pet
                    .show_default_bubble(format!("🔔 {who} 来敲门串门啦！"));
                effects.push(DaemonEffect::PlaySound(SoundCue::KnockChime));
                if self.effective_visible() {
                    effects.push(self.update_main_scene_effect());
                }
                effects.push(DaemonEffect::BroadcastSnapshot);
            }
            VisitEvent::KnockSent {
                target_uid,
                target_nick,
            } => {
                self.outgoing_knock_target = Some(target_uid);
                self.visit.phase = VisitSessionPhase::OutgoingKnock;
                self.visit.notice = Some(format!("正在等待 {target_nick} 应门…"));
                effects.push(DaemonEffect::BroadcastSnapshot);
            }
            VisitEvent::KnockDeclined { target_nick, .. } => {
                self.outgoing_knock_target = None;
                if self.visit.phase == VisitSessionPhase::OutgoingKnock {
                    self.visit.phase = VisitSessionPhase::Idle;
                }
                self.visit.notice = Some(format!("{target_nick} 暂时不方便接待"));
                effects.push(DaemonEffect::BroadcastSnapshot);
            }
            VisitEvent::KnockCancelled { from_uid, .. } => {
                let matches_pending = self
                    .pending_incoming_knock
                    .as_ref()
                    .is_some_and(|k| k.from_uid.eq_ignore_ascii_case(&from_uid));
                if matches_pending {
                    self.pending_incoming_knock = None;
                    self.visit.incoming_knock_from = None;
                    if self.visit.phase == VisitSessionPhase::IncomingKnock {
                        self.visit.phase = VisitSessionPhase::Idle;
                    }
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            VisitEvent::RoomJoined {
                room,
                peer_appearance,
            } => {
                self.pending_incoming_knock = None;
                self.outgoing_knock_target = None;
                self.visit.incoming_knock_from = None;
                self.visit.notice = None;

                let guest_breed = peer_appearance
                    .as_ref()
                    .map(|a| a.skin.id.as_str())
                    .unwrap_or(room.peer.breed.as_str());
                let mut guest = GuestPetState::new(
                    &room.peer.uid,
                    &room.peer.nick,
                    guest_breed,
                    self.settings.visit_guest_show_typing,
                );
                if let Some(app) = &peer_appearance {
                    apply_visit_appearance_to_guest(&mut guest, app);
                }
                guest.dock_mode = self.visit.dock_mode;
                guest.set_prop(self.visit.guest_prop);

                self.visit.phase = VisitSessionPhase::Visiting;
                self.visit.active_guest_uid = Some(room.peer.uid);
                self.visit.active_guest_nick = Some(room.peer.nick);
                self.visit.active_guest_breed = Some(guest.breed.clone());

                let guest_scene = self.build_guest_scene(&guest);
                let logical_size = scaled_logical_size(
                    DEFAULT_LOGICAL_WIDTH,
                    DEFAULT_LOGICAL_HEIGHT,
                    self.settings.scale,
                );
                self.guest = Some(guest);

                effects.push(DaemonEffect::PlaySound(SoundCue::KnockChime));
                effects.push(DaemonEffect::shell(ShellCommand::AttachGuest {
                    scene: Box::new(guest_scene),
                    logical_size: Some(logical_size),
                    position: None,
                    dock_mode: self.visit.dock_mode,
                    visible: self.effective_visible(),
                }));
                effects.push(DaemonEffect::visit(VisitCommand::SendSkin {
                    appearance: self.local_visit_appearance(),
                }));
                effects.push(DaemonEffect::visit(VisitCommand::SendProp {
                    prop: VisitWireProp::from(self.visit.my_prop),
                    detach: false,
                }));
                effects.push(DaemonEffect::BroadcastSnapshot);
            }
            VisitEvent::PeerProfile(peer) => {
                if let Some(guest) = &mut self.guest {
                    guest.nick = peer.nick.clone();
                    guest.breed = peer.breed.clone();
                }
                if let Some(guest_ref) = &self.guest {
                    self.visit.active_guest_nick = Some(peer.nick);
                    self.visit.active_guest_breed = Some(peer.breed);
                    if self.effective_visible() {
                        let scene = self.build_guest_scene(guest_ref);
                        effects.push(DaemonEffect::shell(ShellCommand::UpdateScene {
                            surface: SurfaceId::VisitGuest,
                            scene: Box::new(scene),
                        }));
                    }
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            VisitEvent::PeerLeft { nick, .. } => {
                let had_guest = self.guest.take().is_some();
                self.clear_active_guest_fields();
                self.visit.phase = VisitSessionPhase::Idle;
                self.visit.notice = Some(format!("{nick} 已离开串门"));
                self.pet.show_default_bubble(format!("👋 {nick} 先走啦~"));
                if had_guest {
                    effects.push(DaemonEffect::shell(ShellCommand::DetachGuest));
                }
                if self.effective_visible() {
                    effects.push(self.update_main_scene_effect());
                }
                effects.push(DaemonEffect::BroadcastSnapshot);
            }
            VisitEvent::RemoteKeyPulse { .. } => {
                if let Some(guest) = &mut self.guest {
                    guest.on_remote_key_pulse();
                }
                if self.effective_visible() {
                    if let Some(guest_ref) = &self.guest {
                        let scene = self.build_guest_scene(guest_ref);
                        effects.push(DaemonEffect::shell(ShellCommand::UpdateScene {
                            surface: SurfaceId::VisitGuest,
                            scene: Box::new(scene),
                        }));
                    }
                }
            }
            VisitEvent::RemoteSkin { appearance } => {
                if let (Some(guest), Some(app)) = (&mut self.guest, appearance) {
                    apply_visit_appearance_to_guest(guest, &app);
                    self.visit.active_guest_breed = Some(guest.breed.clone());
                }
                if let Some(guest_ref) = &self.guest {
                    if self.effective_visible() {
                        let scene = self.build_guest_scene(guest_ref);
                        effects.push(DaemonEffect::shell(ShellCommand::UpdateScene {
                            surface: SurfaceId::VisitGuest,
                            scene: Box::new(scene),
                        }));
                    }
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            VisitEvent::RemoteProp { prop, detach } => {
                let mapped = if detach {
                    CompanionProp::Pure
                } else {
                    CompanionProp::from(prop)
                };
                self.visit.guest_prop = mapped;
                if let Some(guest) = &mut self.guest {
                    guest.set_prop(mapped);
                }
                if self.effective_visible() {
                    if let Some(guest_ref) = &self.guest {
                        let scene = self.build_guest_scene(guest_ref);
                        effects.push(DaemonEffect::shell(ShellCommand::UpdateScene {
                            surface: SurfaceId::VisitGuest,
                            scene: Box::new(scene),
                        }));
                    }
                }
                self.sync_open_context_menu(&mut effects);
                effects.push(DaemonEffect::BroadcastSnapshot);
            }
            VisitEvent::RemoteBubble { text, .. } => {
                if !text.trim().is_empty() {
                    if let Some(guest) = &mut self.guest {
                        guest.show_default_chat_bubble(&text);
                    }
                    if let Some(guest_ref) = &self.guest {
                        effects.push(DaemonEffect::PlaySound(SoundCue::BubblePop));
                        if self.effective_visible() {
                            let scene = self.build_guest_scene(guest_ref);
                            effects.push(DaemonEffect::shell(ShellCommand::UpdateScene {
                                surface: SurfaceId::VisitGuest,
                                scene: Box::new(scene),
                            }));
                        }
                    }
                }
            }
            VisitEvent::BubbleModerated { text, muted, .. } => {
                if !muted && !text.trim().is_empty() {
                    self.pet.show_default_bubble(&text);
                    if self.effective_visible() {
                        effects.push(self.update_main_scene_effect());
                    }
                }
            }
            VisitEvent::RemotePet { kind } => {
                match kind {
                    VisitPetKind::Head => self.pet.trigger_head_click(),
                    VisitPetKind::Chin => self.pet.trigger_chin_click(),
                }
                self.pet.set_timed_expression(PetExpression::Love, 1.4);
                effects.push(DaemonEffect::PlaySound(SoundCue::PetClick));
                if self.is_purr_audible() {
                    effects.push(DaemonEffect::PlaySound(SoundCue::Purr));
                }
                if self.effective_visible() {
                    effects.push(self.update_main_scene_effect());
                }
            }
            VisitEvent::RemotePat => {
                self.pet.trigger_head_click();
                self.pet.set_timed_expression(PetExpression::Love, 1.4);
                effects.push(DaemonEffect::PlaySound(SoundCue::PetClick));
                if self.is_purr_audible() {
                    effects.push(DaemonEffect::PlaySound(SoundCue::Purr));
                }
                if self.effective_visible() {
                    effects.push(self.update_main_scene_effect());
                }
            }
            VisitEvent::RemoteBoop => {
                self.pet.trigger_nose_click();
                self.pet.set_timed_expression(PetExpression::Surprised, 1.2);
                effects.push(DaemonEffect::PlaySound(SoundCue::PetClick));
                if self.effective_visible() {
                    effects.push(self.update_main_scene_effect());
                }
            }
            VisitEvent::RemoteTail { .. } => {
                self.pet.trigger_tail_click();
                self.pet.set_timed_expression(PetExpression::Happy, 1.4);
                effects.push(DaemonEffect::PlaySound(SoundCue::PetMeow));
                if self.effective_visible() {
                    effects.push(self.update_main_scene_effect());
                }
            }
            VisitEvent::UidFriendPending { requests } => {
                self.visit.pending_friend_requests.clear();
                for req in requests {
                    if req.from_uid.is_empty() {
                        continue;
                    }
                    let already_saved = self
                        .visit
                        .friends
                        .iter()
                        .any(|f| f.uid.eq_ignore_ascii_case(&req.from_uid));
                    if already_saved {
                        effects.push(DaemonEffect::visit(VisitCommand::ReplyUidFriendRequest {
                            req_id: req.req_id,
                            from_uid: req.from_uid,
                            accept: true,
                        }));
                    } else if !self.visit.pending_friend_requests.iter().any(|r| {
                        r.req_id == req.req_id || r.from_uid.eq_ignore_ascii_case(&req.from_uid)
                    }) {
                        self.visit
                            .pending_friend_requests
                            .push(PendingFriendRequest {
                                req_id: req.req_id,
                                from_uid: req.from_uid,
                                from_nick: req.from_nick,
                                note: req.note,
                            });
                    }
                }
                effects.push(DaemonEffect::BroadcastSnapshot);
            }
            VisitEvent::UidFriendIncoming(req) => {
                let already_saved = self
                    .visit
                    .friends
                    .iter()
                    .any(|f| f.uid.eq_ignore_ascii_case(&req.from_uid));
                if already_saved {
                    effects.push(DaemonEffect::visit(VisitCommand::ReplyUidFriendRequest {
                        req_id: req.req_id,
                        from_uid: req.from_uid,
                        accept: true,
                    }));
                } else if !req.from_uid.is_empty() {
                    self.visit.pending_friend_requests.retain(|r| {
                        !(r.req_id == req.req_id || r.from_uid.eq_ignore_ascii_case(&req.from_uid))
                    });
                    self.visit.pending_friend_requests.insert(
                        0,
                        PendingFriendRequest {
                            req_id: req.req_id,
                            from_uid: req.from_uid.clone(),
                            from_nick: req.from_nick.clone(),
                            note: req.note.clone(),
                        },
                    );
                    let note_part = if req.note.trim().is_empty() {
                        String::new()
                    } else {
                        format!("「{}」", req.note.trim())
                    };
                    self.visit.notice = Some(format!(
                        "📩 收到来自 {} ({}) 的好友请求{}",
                        req.from_nick, req.from_uid, note_part
                    ));
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            VisitEvent::UidFriendSent {
                target_uid,
                target_online,
                target_nick,
            } => {
                let label = if target_nick.trim().is_empty() {
                    target_uid.clone()
                } else {
                    format!("{} ({target_uid})", target_nick.trim())
                };
                self.visit.notice = Some(if target_online {
                    format!("📨 已向 {label} 发送好友申请，等待对方同意…")
                } else {
                    format!("📨 已向 {target_uid} 发送好友申请，对方上线后将自动收到提醒")
                });
                effects.push(DaemonEffect::BroadcastSnapshot);
            }
            VisitEvent::UidFriendAccepted {
                peer_uid,
                peer_nick,
                peer_breed,
            }
            | VisitEvent::RoomFriendExchanged {
                peer_uid,
                peer_nick,
                peer_breed,
                ..
            } => {
                self.visit
                    .pending_friend_requests
                    .retain(|r| !r.from_uid.eq_ignore_ascii_case(&peer_uid));
                if self
                    .upsert_saved_friend(&peer_uid, Some(peer_nick.clone()), None, Some(peer_breed))
                    .is_some()
                {
                    self.sync_friends_to_extra();
                    let friend_uids = self.friend_uids();
                    effects.push(DaemonEffect::visit(VisitCommand::UpdateDoorPolicy {
                        policy: door_policy_to_wire(self.door_policy),
                        friend_uids: friend_uids.clone(),
                    }));
                    if !friend_uids.is_empty() {
                        effects.push(DaemonEffect::visit(VisitCommand::CheckFriends {
                            uids: friend_uids,
                        }));
                    }
                    effects.push(DaemonEffect::SaveSettings);
                }
                self.visit.notice = Some(format!("🎉 已和 {peer_nick} ({peer_uid}) 成为好友！"));
                effects.push(DaemonEffect::BroadcastSnapshot);
            }
            VisitEvent::UidFriendDeclined {
                target_uid,
                target_nick,
            } => {
                let who = if target_nick.trim().is_empty() {
                    target_uid
                } else {
                    target_nick
                };
                self.visit.notice = Some(format!("{who} 暂未通过你的好友申请"));
                effects.push(DaemonEffect::BroadcastSnapshot);
            }
            VisitEvent::UidFriendReqRemoved { req_id, from_uid } => {
                let before = self.visit.pending_friend_requests.len();
                self.visit.pending_friend_requests.retain(|r| {
                    let req_matches = !req_id.is_empty() && r.req_id == req_id;
                    let uid_matches =
                        !from_uid.is_empty() && r.from_uid.eq_ignore_ascii_case(&from_uid);
                    !(req_matches || uid_matches)
                });
                if self.visit.pending_friend_requests.len() != before {
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            VisitEvent::UidFriendRemoved { peer_uid } => {
                let before_friends = self.visit.friends.len();
                let before_pending = self.visit.pending_friend_requests.len();
                self.visit
                    .friends
                    .retain(|f| !f.uid.eq_ignore_ascii_case(&peer_uid));
                self.visit
                    .pending_friend_requests
                    .retain(|r| !r.from_uid.eq_ignore_ascii_case(&peer_uid));
                if self.visit.friends.len() != before_friends {
                    self.sync_friends_to_extra();
                    effects.push(DaemonEffect::visit(VisitCommand::UpdateDoorPolicy {
                        policy: door_policy_to_wire(self.door_policy),
                        friend_uids: self.friend_uids(),
                    }));
                    effects.push(DaemonEffect::SaveSettings);
                }
                if self.visit.friends.len() != before_friends
                    || self.visit.pending_friend_requests.len() != before_pending
                {
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            VisitEvent::ProfileModerated { nick, .. } => {
                let clean = nick.trim();
                if !clean.is_empty() {
                    self.visit.my_nick = clean.to_string();
                    self.settings.extra.insert(
                        EXTRA_KEY_VISIT_NICK.to_string(),
                        Value::String(clean.to_string()),
                    );
                    effects.push(DaemonEffect::SaveSettings);
                    effects.push(DaemonEffect::BroadcastSnapshot);
                }
            }
            VisitEvent::ServerError { code, message } => {
                if self.visit.phase == VisitSessionPhase::OutgoingKnock {
                    self.outgoing_knock_target = None;
                    self.visit.phase = VisitSessionPhase::Idle;
                }
                self.visit.notice = Some(format!("{message} ({code})"));
                effects.push(DaemonEffect::BroadcastSnapshot);
            }
            VisitEvent::MatchWaiting { .. }
            | VisitEvent::MatchCancelled { .. }
            | VisitEvent::MatchStats(_)
            | VisitEvent::RoomFriendReqSent
            | VisitEvent::RoomFriendReqReceived { .. }
            | VisitEvent::RoomFriendReqDeclined
            | VisitEvent::RoomFriendReqClosed
            | VisitEvent::OtherRelay { .. } => {}
        }

        self.sync_open_context_menu(&mut effects);
        effects
    }
}

/// Build CLI arguments passed when spawning the on-demand `--panel` child process.
pub fn build_panel_spawn_args(
    socket_path: &Path,
    tab: Option<PanelTabTarget>,
) -> Vec<std::ffi::OsString> {
    let mut args = vec![
        std::ffi::OsString::from("--panel"),
        std::ffi::OsString::from("--socket"),
        socket_path.as_os_str().to_os_string(),
    ];
    if let Some(target) = tab {
        args.push(std::ffi::OsString::from("--tab"));
        args.push(std::ffi::OsString::from(target.as_str()));
    }
    args
}

/// Manages the single on-demand `--panel` `Panel Process` child PID, avoiding duplicate spawns
/// and reaping exited children cleanly (`try_wait`) so zero zombie processes linger.
pub struct PanelProcessManager {
    socket_path: PathBuf,
    active_child: Option<Child>,
}

impl PanelProcessManager {
    pub fn new(socket_path: PathBuf) -> Self {
        Self {
            socket_path,
            active_child: None,
        }
    }

    /// Reap the `--panel` child process if it has exited (`try_wait`).
    pub fn reap_if_exited(&mut self) {
        let should_clear = match &mut self.active_child {
            Some(child) => match child.try_wait() {
                Ok(Some(status)) => {
                    tracing::debug!("--panel child (pid={}) exited ({status})", child.id());
                    true
                }
                Ok(None) => false,
                Err(err) => {
                    tracing::warn!("failed polling --panel child status: {err}");
                    true
                }
            },
            None => false,
        };
        if should_clear {
            self.active_child = None;
        }
    }

    /// Spawn `current_exe() --panel --socket <socket_path> [--tab <tab>]` if no `--panel` child
    /// or connected IPC client is already active; when a panel is already open, broadcasts
    /// [`DaemonToPanel::FocusTab`] over the Unix socket so it switches tabs immediately.
    pub fn open_panel(
        &mut self,
        ipc_server: &PanelIpcServer,
        tab: Option<PanelTabTarget>,
    ) -> io::Result<bool> {
        self.reap_if_exited();
        if let Some(existing) = &self.active_child {
            if let Some(target) = tab {
                ipc_server.broadcast_focus_tab(target);
            }
            tracing::debug!(
                "--panel child (pid={}) already active; focused tab={:?}",
                existing.id(),
                tab
            );
            return Ok(false);
        }
        if ipc_server.connected_clients() > 0 {
            if let Some(target) = tab {
                ipc_server.broadcast_focus_tab(target);
            }
            tracing::debug!(
                "--panel client already connected over IPC ({}); focused tab={:?}",
                ipc_server.connected_clients(),
                tab
            );
            return Ok(false);
        }

        let exe = std::env::current_exe()?;
        let args = build_panel_spawn_args(&self.socket_path, tab);
        let child = Command::new(exe).args(args).stdin(Stdio::null()).spawn()?;

        tracing::info!(
            "spawned --panel child process (pid={}, tab={:?})",
            child.id(),
            tab
        );
        self.active_child = Some(child);
        Ok(true)
    }

    /// Politely close via IPC, then `SIGTERM` and reap any active `--panel` child on shutdown.
    pub fn shutdown(&mut self, ipc_server: &PanelIpcServer) {
        self.reap_if_exited();
        let Some(mut child) = self.active_child.take() else {
            return;
        };

        ipc_server.broadcast_close();
        if wait_child_bounded(&mut child, Duration::from_millis(160)) {
            return;
        }
        terminate_and_reap_child(&mut child);
    }
}

impl Drop for PanelProcessManager {
    fn drop(&mut self) {
        self.reap_if_exited();
        if let Some(mut child) = self.active_child.take() {
            terminate_and_reap_child(&mut child);
        }
    }
}

fn terminate_and_reap_child(child: &mut Child) {
    let pid = child.id() as libc::pid_t;
    if pid > 0 {
        unsafe {
            let _ = libc::kill(pid, libc::SIGTERM);
        }
    }
    if wait_child_bounded(child, Duration::from_millis(160)) {
        return;
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn wait_child_bounded(child: &mut Child, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Ok(Some(_)) = child.try_wait() {
            return true;
        }
        thread::sleep(Duration::from_millis(10));
    }
    matches!(child.try_wait(), Ok(Some(_)))
}

/// Debounce interval (`250ms`) deferring synchronous `file.sync_all()` disk writes on btrfs/ext4
/// during high-frequency slider drags and window resize streams while keeping live Wayland scene
/// updates at 0ms latency.
pub const PERSIST_DEBOUNCE_WINDOW: Duration = Duration::from_millis(250);

/// Coalesces continuous `SaveSettingsDebounced` / `SaveWardrobeDebounced` requests across a
/// [`PERSIST_DEBOUNCE_WINDOW`] (`250ms`) quiet window, flushing immediately on discrete saves,
/// slider release (`FlushPendingSaves`), timer expiry, or daemon shutdown.
#[derive(Debug, Clone, Default)]
pub struct PersistDebouncer {
    settings_deadline: Option<Instant>,
    wardrobe_deadline: Option<Instant>,
}

impl PersistDebouncer {
    #[inline]
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub const fn has_pending(&self) -> bool {
        self.settings_deadline.is_some() || self.wardrobe_deadline.is_some()
    }

    #[inline]
    pub fn schedule_settings(&mut self, now: Instant) {
        self.settings_deadline = Some(now + PERSIST_DEBOUNCE_WINDOW);
    }

    #[inline]
    pub fn schedule_wardrobe(&mut self, now: Instant) {
        self.wardrobe_deadline = Some(now + PERSIST_DEBOUNCE_WINDOW);
    }

    #[inline]
    pub fn cancel_settings(&mut self) {
        self.settings_deadline = None;
    }

    #[inline]
    pub fn cancel_wardrobe(&mut self) {
        self.wardrobe_deadline = None;
    }

    /// Return `(save_settings_now, save_wardrobe_now)` for any pending debounce timers whose
    /// `250ms` quiet deadline has been reached at `now`.
    #[inline]
    pub fn flush_due(&mut self, now: Instant) -> (bool, bool) {
        let save_settings = self.settings_deadline.is_some_and(|d| now >= d);
        if save_settings {
            self.settings_deadline = None;
        }
        let save_wardrobe = self.wardrobe_deadline.is_some_and(|d| now >= d);
        if save_wardrobe {
            self.wardrobe_deadline = None;
        }
        (save_settings, save_wardrobe)
    }

    /// Drain and return `(save_settings_now, save_wardrobe_now)` immediately (used on slider
    /// `.on_release()` `FlushPendingSaves` and daemon shutdown teardown).
    #[inline]
    pub fn flush_all(&mut self) -> (bool, bool) {
        (
            self.settings_deadline.take().is_some(),
            self.wardrobe_deadline.take().is_some(),
        )
    }

    /// Shortest remaining wait until the next pending debounced disk write is due.
    #[inline]
    pub fn next_timeout(&self, now: Instant) -> Option<Duration> {
        let s = self
            .settings_deadline
            .map(|d| d.saturating_duration_since(now));
        let w = self
            .wardrobe_deadline
            .map(|d| d.saturating_duration_since(now));
        match (s, w) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }
}

/// Clamp `base_timeout` (e.g. from [`DaemonCore::recommended_poll_timeout`]) so even a 4Hz sleeping
/// or 0Hz `DeepSleepStatic`/hidden daemon wakes promptly to commit pending debounced saves.
#[inline]
pub fn clamp_poll_timeout_for_debouncer(
    base_timeout: Option<Duration>,
    debouncer: &PersistDebouncer,
    now: Instant,
) -> Option<Duration> {
    if !debouncer.has_pending() {
        return base_timeout;
    }
    match (base_timeout, debouncer.next_timeout(now)) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

fn persist_settings_safely(profile_dir: &Path, settings: &ProfileSettings) {
    if let Err(err) = save_settings_in(profile_dir, settings) {
        tracing::warn!(
            "failed saving Drop-In Profile settings to {}: {err}",
            profile_dir.display()
        );
    }
}

fn persist_wardrobe_safely(profile_dir: &Path, wardrobe: &WardrobeState) {
    if let Err(err) = save_wardrobe_state(profile_dir, wardrobe) {
        tracing::warn!(
            "failed saving Drop-In Profile wardrobe.json to {}: {err}",
            profile_dir.display()
        );
    }
}

fn persist_client_uid_safely(profile_dir: &Path, uid: &str) {
    let path = client_uid_path_in(profile_dir);
    if let Err(err) = atomic_write_bytes(&path, uid.as_bytes()) {
        tracing::warn!(
            "failed saving Drop-In Profile .client-uid to {}: {err}",
            path.display()
        );
    }
}

fn sync_default_xdg_autostart(enabled: bool) {
    let Some(desktop_path) = default_autostart_desktop_path() else {
        tracing::warn!("cannot sync XDG autostart: neither XDG_CONFIG_HOME nor HOME is set");
        return;
    };
    let raw_exec =
        std::env::current_exe().unwrap_or_else(|_| PathBuf::from("/usr/bin/kurocat-wayland"));
    let exec_path = sanitize_autostart_exec_path(&raw_exec);
    if let Err(err) = sync_xdg_autostart_at(&desktop_path, enabled, &exec_path) {
        tracing::warn!(
            "failed syncing XDG autostart entry at {}: {err}",
            desktop_path.display()
        );
    }
}

trait DaemonShellDriver<R: PetRenderer> {
    fn should_exit(&self) -> bool;
    fn step(
        &mut self,
        renderer: &mut R,
        timeout: Option<Duration>,
    ) -> Result<Vec<WaylandEvent>, WaylandError>;
    fn release_all_surfaces(&mut self, renderer: &mut R);
    fn shutdown(&mut self, renderer: &mut R);
}

impl<R: PetRenderer> DaemonShellDriver<R> for WaylandShell {
    #[inline]
    fn should_exit(&self) -> bool {
        WaylandShell::should_exit(self)
    }

    #[inline]
    fn step(
        &mut self,
        renderer: &mut R,
        timeout: Option<Duration>,
    ) -> Result<Vec<WaylandEvent>, WaylandError> {
        WaylandShell::step(self, renderer, timeout)
    }

    #[inline]
    fn release_all_surfaces(&mut self, renderer: &mut R) {
        WaylandShell::release_all_surfaces(self, renderer);
    }

    #[inline]
    fn shutdown(&mut self, renderer: &mut R) {
        WaylandShell::shutdown(self, renderer);
    }
}

trait RuntimePetRenderer: PetRenderer {
    fn active_mode(&self) -> RenderMode;
    fn fallback_notice(&self) -> Option<&str>;
    fn set_desired_mode(&mut self, mode: RenderMode) -> bool;
}

impl RuntimePetRenderer for HybridPetRenderer {
    #[inline]
    fn active_mode(&self) -> RenderMode {
        HybridPetRenderer::active_mode(self)
    }

    #[inline]
    fn fallback_notice(&self) -> Option<&str> {
        HybridPetRenderer::fallback_notice(self)
    }

    #[inline]
    fn set_desired_mode(&mut self, mode: RenderMode) -> bool {
        HybridPetRenderer::set_desired_mode(self, mode)
    }
}

/// Release all live mapped surfaces on the old backend strictly BEFORE switching
/// `renderer` to `mode`, then sync active/fallback renderer status back into `core`
/// and return any resulting follow-up [`DaemonEffect`]s (e.g. corrective `v_skin` + snapshot).
fn apply_render_mode_switch<S, R>(
    shell: &mut S,
    renderer: &mut R,
    core: &mut DaemonCore,
    mode: RenderMode,
) -> Vec<DaemonEffect>
where
    S: DaemonShellDriver<R>,
    R: RuntimePetRenderer,
{
    shell.release_all_surfaces(renderer);
    renderer.set_desired_mode(mode);
    core.sync_renderer_state(
        renderer.active_mode(),
        renderer.fallback_notice().map(ToString::to_string),
    )
}

/// Resolve any [`DaemonEffect::SetRenderMode`] switches in `effects` against `(shell, renderer, core)`
/// strictly before dispatching outbound [`VisitCommand::SendSkin`] effects, refreshing and
/// deduplicating any `SendSkin` in the batch to the true post-switch `core.local_visit_appearance()`
/// so an immediate 3D -> 2D fallback never transmits a stale `renderMode: "3d"` packet.
fn resolve_effects_with_render_mode_switches<S, R>(
    effects: Vec<DaemonEffect>,
    core: &mut DaemonCore,
    shell: &mut S,
    renderer: &mut R,
) -> Vec<DaemonEffect>
where
    S: DaemonShellDriver<R>,
    R: RuntimePetRenderer,
{
    if !effects
        .iter()
        .any(|fx| matches!(fx, DaemonEffect::SetRenderMode(_)))
    {
        return effects;
    }

    let mut pending_effects = Vec::with_capacity(effects.len() + 2);
    for fx in effects {
        if let DaemonEffect::SetRenderMode(mode) = fx {
            pending_effects.extend(apply_render_mode_switch(shell, renderer, core, mode));
        } else {
            pending_effects.push(fx);
        }
    }

    let latest_appearance = core.local_visit_appearance();
    let mut emitted_send_skin = false;
    let mut resolved = Vec::with_capacity(pending_effects.len());
    for fx in pending_effects {
        match fx {
            DaemonEffect::Visit(cmd) if matches!(cmd.as_ref(), VisitCommand::SendSkin { .. }) => {
                if !emitted_send_skin {
                    emitted_send_skin = true;
                    resolved.push(DaemonEffect::visit(VisitCommand::SendSkin {
                        appearance: latest_appearance.clone(),
                    }));
                }
            }
            other => resolved.push(other),
        }
    }
    resolved
}

fn run_shell_loop_with_teardown<S, R, StepFn>(
    shell: &mut S,
    renderer: &mut R,
    shutdown_requested: &AtomicBool,
    mut on_events: StepFn,
) -> Result<(), DaemonError>
where
    S: DaemonShellDriver<R>,
    R: PetRenderer,
    StepFn: FnMut(&mut S, &mut R, Vec<WaylandEvent>, bool) -> Option<Duration>,
{
    let loop_result = (|| -> Result<(), DaemonError> {
        let initial_wl_events = shell.step(renderer, Some(Duration::ZERO))?;
        let mut next_timeout = on_events(shell, renderer, initial_wl_events, true);

        while !shell.should_exit() && !shutdown_requested.load(Ordering::Relaxed) {
            let wl_events = shell.step(renderer, next_timeout)?;
            next_timeout = on_events(shell, renderer, wl_events, false);
        }
        Ok(())
    })();

    // ADR 0007 invariant: PetRenderer::release_surface() MUST run before WlSurface teardown
    // across every exit path (SIGINT/SIGTERM, TrayAction::Quit, PanelCommand::QuitDaemon,
    // SurfaceClosed, or compositor disconnect).
    shell.shutdown(renderer);
    loop_result
}

fn spawn_signal_watcher(
    rt_handle: &tokio::runtime::Handle,
    shutdown_flag: Arc<AtomicBool>,
    waker: ShellWaker,
) {
    rt_handle.spawn(async move {
        use tokio::signal::unix::{signal, SignalKind};

        let mut sigint = match signal(SignalKind::interrupt()) {
            Ok(s) => Some(s),
            Err(err) => {
                tracing::warn!("failed registering SIGINT handler: {err}");
                None
            }
        };
        let mut sigterm = match signal(SignalKind::terminate()) {
            Ok(s) => Some(s),
            Err(err) => {
                tracing::warn!("failed registering SIGTERM handler: {err}");
                None
            }
        };

        tokio::select! {
            _ = async {
                match &mut sigint {
                    Some(s) => { let _ = s.recv().await; }
                    None => std::future::pending::<()>().await,
                }
            } => {
                tracing::info!("received SIGINT; shutting down kurocat-wayland cleanly");
            }
            _ = async {
                match &mut sigterm {
                    Some(s) => { let _ = s.recv().await; }
                    None => std::future::pending::<()>().await,
                }
            } => {
                tracing::info!("received SIGTERM; shutting down kurocat-wayland cleanly");
            }
        }

        shutdown_flag.store(true, Ordering::SeqCst);
        waker.wake();
    });
}

/// Launch and drive the resident `kurocat-wayland` daemon until clean exit or `SIGINT`/`SIGTERM`.
pub fn run_daemon(custom_socket_path: Option<PathBuf>) -> Result<(), DaemonError> {
    let profile_dir = default_profile_dir();
    let settings = load_settings_or_default_in(&profile_dir);
    let wardrobe = load_wardrobe_state_or_default(&profile_dir);
    let client_uid = match load_or_create_client_uid_in(&profile_dir) {
        Ok(uid) => uid,
        Err(err) => {
            let fallback = generate_client_uid();
            tracing::warn!(
                "could not persist .client-uid in {} ({err}); using ephemeral {fallback}",
                profile_dir.display()
            );
            fallback
        }
    };

    let socket_path = custom_socket_path.unwrap_or_else(default_socket_path);

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("kurocat-async")
        .enable_all()
        .build()?;
    let rt_handle = rt.handle().clone();
    let _rt_enter = rt.enter();

    // 1. Connect Wayland shell (`Overlay Surface` or automatic `xdg_toplevel` `Graceful Fallback`)
    //    `shell` MUST be declared BEFORE `renderer`: Rust drops locals in reverse declaration
    //    order, so `renderer` drops strictly before `shell` while `wl_display` is still alive
    //    (even on early `?` return or panic unwind).
    let boot_pet = PetState::from_profile(&settings);
    let initial_main_scene = RenderScene::Main(
        MainPetScene::from_profile(boot_pet, &settings)
            .with_wardrobe(wardrobe.clone())
            .with_profile_dir(profile_dir.clone()),
    );
    let shell_cfg = WaylandShellConfig::from_profile(&settings, initial_main_scene);
    let mut shell = WaylandShell::connect(shell_cfg)?;
    let mut renderer = HybridPetRenderer::new(settings.render_mode_enum());
    let shell_waker = shell.waker();

    // 2. Start read-only `evdev` + `xkbcommon` global input listener (non-fatal on PermissionDenied)
    let (input_tx, input_rx) = mpsc::channel::<GlobalInputEvent>();
    let input_stop = Arc::new(AtomicBool::new(false));
    let input_waker = shell_waker.clone();
    let evdev_cfg = EvdevListenerConfig {
        pause_hotkey: settings.pause_hotkey.clone(),
        expression_hotkeys_enabled: settings.expression_hotkeys,
        ..EvdevListenerConfig::default()
    };
    let (initial_input_status, evdev_handle) =
        spawn_evdev_listener_with_callback(evdev_cfg, input_stop, move |ev| {
            let _ = input_tx.send(ev);
            input_waker.wake();
        });

    // 3. Initialize pure daemon state machine + Unix domain socket IPC server
    let mut core = DaemonCore::new(settings, client_uid, initial_input_status)
        .with_profile_dir(profile_dir.clone())
        .with_wardrobe(wardrobe);
    let _ = core.sync_renderer_state(
        renderer.active_mode(),
        renderer.fallback_notice().map(ToString::to_string),
    );
    if core.settings.autostart_enabled() {
        sync_default_xdg_autostart(true);
    }
    core.overlay_mode = shell.overlay_mode();
    core.grab_coordinate_mode = shell.grab_coordinate_mode();
    core.connected_outputs = shell.connected_outputs();
    core.active_output = shell.active_output();
    core.output_logical_size = shell.output_logical_size();

    let ipc_waker = shell_waker.clone();
    let mut ipc_server =
        PanelIpcServer::bind_at_with_waker(&socket_path, core.snapshot(), move || {
            ipc_waker.wake();
        })?;
    let mut panel_mgr = PanelProcessManager::new(socket_path);

    // 4. Initialize lightweight procedural audio engine (`rodio`, silent fallback if no device)
    let mut audio = AudioEngine::new(AudioConfig::from_profile(&core.settings));

    // 5. Spawn native D-Bus StatusNotifierItem tray (`ksni`, non-fatal if no watcher/D-Bus)
    let (tray_tx, tray_rx) = mpsc::channel::<TrayAction>();
    let tray_waker = shell_waker.clone();
    let mut tray = TrayController::spawn(
        &rt_handle,
        TrayState::from_snapshot(&core.snapshot()),
        move |action| {
            let _ = tray_tx.send(action);
            tray_waker.wake();
        },
    );

    // 6. Start official `wss://kurocat.org/ws/visit` WebSocket client (non-fatal offline fallback)
    let ws_url = std::env::var("KUROCAT_VISIT_WS_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_VISIT_WS_URL.to_string());

    let (visit_event_tx, visit_event_rx) = mpsc::channel::<VisitEvent>();
    let mut visit_handle: Option<VisitClientHandle> =
        match VisitClientHandle::connect(core.build_visit_client_config(&ws_url)) {
            Ok(mut handle) => {
                if let Some(mut tokio_rx) = handle.take_receiver() {
                    let visit_waker = shell_waker.clone();
                    rt_handle.spawn(async move {
                        while let Some(ev) = tokio_rx.recv().await {
                            if visit_event_tx.send(ev).is_err() {
                                break;
                            }
                            visit_waker.wake();
                        }
                    });
                }
                Some(handle)
            }
            Err(err) => {
                tracing::warn!("Visit client disabled / offline fallback ({err})");
                core.visit.connection = VisitConnectionState::Offline;
                core.visit.notice = Some(format!("联机离线：{err}"));
                ipc_server.broadcast_snapshot(core.snapshot());
                None
            }
        };

    // 7. Start optional Niri `$NIRI_SOCKET` Compositor Awareness listener (silent no-op elsewhere)
    let (compositor_tx, compositor_rx) = mpsc::channel::<CompositorAwarenessState>();
    let niri_waker = shell_waker.clone();
    let niri_handle = spawn_niri_awareness_from_env(move |state| {
        let _ = compositor_tx.send(state);
        niri_waker.wake();
    });

    // 8. Register SIGINT / SIGTERM clean shutdown signal watcher
    let shutdown_requested = Arc::new(AtomicBool::new(false));
    spawn_signal_watcher(
        &rt_handle,
        Arc::clone(&shutdown_requested),
        shell_waker.clone(),
    );

    let mut last_tick = Instant::now();
    let mut last_input_status_check = Instant::now();
    let mut persist_debouncer = PersistDebouncer::new();

    // Helper closure applying batches of declarative `DaemonEffect`s to live adapters.
    #[allow(clippy::too_many_arguments)]
    let dispatch_effects = |effects: Vec<DaemonEffect>,
                            core: &mut DaemonCore,
                            shell: &mut WaylandShell,
                            renderer: &mut HybridPetRenderer,
                            visit_handle: &Option<VisitClientHandle>,
                            audio: &mut AudioEngine,
                            evdev_handle: &kurocat_input::EvdevListenerHandle,
                            ipc_server: &PanelIpcServer,
                            tray: &mut TrayController,
                            panel_mgr: &mut PanelProcessManager,
                            persist_debouncer: &mut PersistDebouncer,
                            shutdown_requested: &AtomicBool| {
        let now = Instant::now();
        let effects = resolve_effects_with_render_mode_switches(effects, core, shell, renderer);
        let (mut need_save, mut need_save_wardrobe) = persist_debouncer.flush_due(now);
        let mut need_save_debounced = false;
        let mut need_save_wardrobe_debounced = false;
        let mut need_flush_pending = false;
        let mut need_broadcast = false;

        for effect in effects {
            match effect {
                DaemonEffect::Shell(cmd) => {
                    shell.enqueue_command(*cmd);
                }
                DaemonEffect::Visit(cmd) => {
                    if let Some(vh) = visit_handle {
                        let _ = vh.send(*cmd);
                    }
                }
                DaemonEffect::PlaySound(cue) => {
                    audio.play(cue);
                }
                DaemonEffect::SyncAudioConfig(cfg) => {
                    audio.set_config(cfg);
                }
                DaemonEffect::SyncAutostart(enabled) => {
                    sync_default_xdg_autostart(enabled);
                }
                DaemonEffect::SetPauseHotkey(spec) => {
                    if let Err(err) = evdev_handle.set_pause_hotkey(&spec) {
                        tracing::warn!("ignoring invalid pauseHotkey {spec:?}: {err}");
                    }
                }
                DaemonEffect::SetExpressionHotkeys(enabled) => {
                    evdev_handle.set_expression_hotkeys_enabled(enabled);
                }
                DaemonEffect::SetRenderMode(_) => {
                    unreachable!("SetRenderMode effects are pre-resolved by resolve_effects_with_render_mode_switches");
                }
                DaemonEffect::SaveSettings => {
                    need_save = true;
                }
                DaemonEffect::SaveSettingsDebounced => {
                    need_save_debounced = true;
                }
                DaemonEffect::SaveWardrobe => {
                    need_save_wardrobe = true;
                }
                DaemonEffect::SaveWardrobeDebounced => {
                    need_save_wardrobe_debounced = true;
                }
                DaemonEffect::FlushPendingSaves => {
                    need_flush_pending = true;
                }
                DaemonEffect::SaveClientUid(uid) => {
                    persist_client_uid_safely(&profile_dir, &uid);
                }
                DaemonEffect::BroadcastSnapshot => {
                    need_broadcast = true;
                }
                DaemonEffect::OpenPanel { tab } => {
                    if let Err(err) = panel_mgr.open_panel(ipc_server, tab) {
                        tracing::warn!("failed spawning --panel child process: {err}");
                    }
                }
                DaemonEffect::Shutdown => {
                    need_flush_pending = true;
                    shutdown_requested.store(true, Ordering::SeqCst);
                    shell.enqueue_command(ShellCommand::Shutdown);
                }
            }
        }

        if need_save_debounced {
            persist_debouncer.schedule_settings(now);
        }
        if need_save_wardrobe_debounced {
            persist_debouncer.schedule_wardrobe(now);
        }
        if need_flush_pending {
            let (fs, fw) = persist_debouncer.flush_all();
            need_save |= fs;
            need_save_wardrobe |= fw;
        }
        if need_save {
            persist_debouncer.cancel_settings();
            persist_settings_safely(&profile_dir, &core.settings);
        }
        if need_save_wardrobe {
            persist_debouncer.cancel_wardrobe();
            persist_wardrobe_safely(&profile_dir, &core.wardrobe);
        }
        if need_broadcast {
            let snap = core.snapshot();
            tray.sync_state(TrayState::from_snapshot(&snap));
            ipc_server.broadcast_snapshot(snap);
        }
    };

    // Main event loop (dynamically paced by CatRig: 30Hz Active -> 15Hz Idle -> 4Hz Sleep -> static;
    // suspended at 0 FPS while hidden by Compositor Awareness).
    // `run_shell_loop_with_teardown` guarantees `shell.shutdown(&mut renderer)` runs strictly BEFORE
    // any `WlSurface` teardown on SIGINT/SIGTERM, TrayAction::Quit, PanelCommand::QuitDaemon, or compositor exit.
    let loop_result = run_shell_loop_with_teardown(
        &mut shell,
        &mut renderer,
        &shutdown_requested,
        |shell, renderer, wl_events, is_initial| {
            if is_initial {
                let mut boot_effects = core.sync_renderer_state(
                    renderer.active_mode(),
                    renderer.fallback_notice().map(ToString::to_string),
                );
                for ev in wl_events {
                    boot_effects.extend(core.on_wayland_event(ev));
                }
                dispatch_effects(
                    boot_effects,
                    &mut core,
                    shell,
                    renderer,
                    &visit_handle,
                    &mut audio,
                    &evdev_handle,
                    &ipc_server,
                    &mut tray,
                    &mut panel_mgr,
                    &mut persist_debouncer,
                    &shutdown_requested,
                );
                return clamp_poll_timeout_for_debouncer(
                    core.recommended_poll_timeout(INPUT_STATUS_SYNC_INTERVAL),
                    &persist_debouncer,
                    Instant::now(),
                );
            }

            let now = Instant::now();
            let elapsed = now.saturating_duration_since(last_tick);
            last_tick = now;

            panel_mgr.reap_if_exited();

            let mut frame_effects = core.sync_renderer_state(
                renderer.active_mode(),
                renderer.fallback_notice().map(ToString::to_string),
            );

            for ev in wl_events {
                frame_effects.extend(core.on_wayland_event(ev));
            }
            while let Ok(comp_state) = compositor_rx.try_recv() {
                frame_effects.extend(core.on_compositor_event(comp_state));
            }
            while let Ok(in_ev) = input_rx.try_recv() {
                frame_effects.extend(core.on_input_event(in_ev));
            }
            while let Ok(tray_act) = tray_rx.try_recv() {
                frame_effects.extend(core.on_tray_action(tray_act));
            }
            while let Some(panel_msg) = ipc_server.try_recv_message() {
                frame_effects.extend(core.on_panel_message(panel_msg));
            }
            while let Ok(v_ev) = visit_event_rx.try_recv() {
                frame_effects.extend(core.on_visit_event(v_ev));
            }

            if now.saturating_duration_since(last_input_status_check) >= INPUT_STATUS_SYNC_INTERVAL
            {
                last_input_status_check = now;
                frame_effects.extend(core.sync_input_status(evdev_handle.status()));
            }

            let tick_dt = compute_tick_dt_secs(elapsed, core.pacing_tier());
            if tick_dt > 0.0 {
                frame_effects.extend(core.on_tick(tick_dt));
            }

            dispatch_effects(
                frame_effects,
                &mut core,
                shell,
                renderer,
                &visit_handle,
                &mut audio,
                &evdev_handle,
                &ipc_server,
                &mut tray,
                &mut panel_mgr,
                &mut persist_debouncer,
                &shutdown_requested,
            );
            clamp_poll_timeout_for_debouncer(
                core.recommended_poll_timeout(INPUT_STATUS_SYNC_INTERVAL),
                &persist_debouncer,
                Instant::now(),
            )
        },
    );

    // Flush any dirty debounced settings/wardrobe writes across every shutdown path
    // (SIGINT/SIGTERM, QuitDaemon, TrayAction::Quit, SurfaceClosed, or compositor disconnect).
    let (flush_settings, flush_wardrobe) = persist_debouncer.flush_all();
    if flush_settings {
        persist_settings_safely(&profile_dir, &core.settings);
    }
    if flush_wardrobe {
        persist_wardrobe_safely(&profile_dir, &core.wardrobe);
    }

    // Deterministic clean teardown:
    // 0. Drop `renderer` (`eglTerminate`) strictly while `shell`'s `wl_display` is still alive
    drop(renderer);
    // 1. Close & reap `--panel` child process (zero zombies)
    panel_mgr.shutdown(&ipc_server);
    // 2. Close & unlink Unix domain socket IPC server
    ipc_server.shutdown();
    // 3. Stop & join optional Niri Compositor Awareness listener and `evdev` global input thread
    if let Some(nh) = niri_handle {
        nh.shutdown();
    }
    evdev_handle.shutdown();
    // 4. Unregister D-Bus StatusNotifierItem tray
    tray.shutdown();
    // 5. Gracefully close Visit WebSocket (`1000 "bye"`)
    if let Some(mut vh) = visit_handle.take() {
        let _ = rt.block_on(vh.shutdown());
    }

    loop_result
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurocat_visit::{VisitPeerProfile, VisitRoomInfo, VisitRoomRole};

    fn sample_core_with_extra() -> DaemonCore {
        let mut settings = ProfileSettings {
            cat_breed: "black".to_string(),
            typing_sound_enabled: true,
            ..Default::default()
        };
        settings
            .extra
            .insert("futurePhase2Field".to_string(), json!({ "intact": true }));

        DaemonCore::new(
            settings,
            "KC-7K9M3P2".to_string(),
            InputAccessStatus::PermissionDenied {
                hint: "Add user to input group".to_string(),
            },
        )
    }

    #[test]
    fn permission_denied_input_surfaces_hint_and_recovers_on_hotplug() {
        let mut core = sample_core_with_extra();
        let snap0 = core.snapshot();
        assert!(!snap0.global_input_active);
        assert_eq!(
            snap0.status_notice.as_deref(),
            Some("Add user to input group")
        );

        let fx = core.sync_input_status(InputAccessStatus::Active {
            keyboards: 1,
            pointers: 1,
        });
        assert_eq!(fx, vec![DaemonEffect::BroadcastSnapshot]);
        let snap1 = core.snapshot();
        assert!(snap1.global_input_active);
        assert!(snap1.status_notice.is_none());
    }

    #[test]
    fn full_visit_lifecycle_attaches_guest_wires_inbound_and_outbound_frames_and_detaches() {
        let mut core = sample_core_with_extra();
        let _ = core.on_wayland_event(WaylandEvent::OutputLogicalSizeChanged {
            width: 1920,
            height: 1080,
        });

        // 1. Incoming knock plays KnockChime and shows notification bubble
        let knock = VisitIncomingKnock {
            from_uid: "KC-9P4Q2W8".to_string(),
            from_nick: "糯米".to_string(),
            from_breed: "ragdoll".to_string(),
            mode: VisitHubMode::Desk,
            from_appearance: None,
        };
        let knock_fx = core.on_visit_event(VisitEvent::IncomingKnock(knock));
        assert_eq!(core.visit.phase, VisitSessionPhase::IncomingKnock);
        assert!(knock_fx.contains(&DaemonEffect::PlaySound(SoundCue::KnockChime)));

        // Accept knock via PanelCommand
        let reply_fx = core.on_panel_command(PanelCommand::VisitReplyKnock { accept: true });
        assert!(
            reply_fx.contains(&DaemonEffect::visit(VisitCommand::ReplyKnock {
                from_uid: "KC-9P4Q2W8".to_string(),
                accept: true,
                mode: VisitHubMode::Desk,
            }))
        );

        // 2. RoomJoined attaches VisitGuest Overlay Surface and broadcasts v_skin + v_prop
        let room = VisitRoomInfo {
            room_id: "room-42".to_string(),
            role: VisitRoomRole::Host,
            mode: VisitHubMode::Desk,
            peer: VisitPeerProfile {
                uid: "KC-9P4Q2W8".to_string(),
                nick: "糯米".to_string(),
                breed: "ragdoll".to_string(),
            },
            matched: false,
            anonymous: false,
            free_chat_unlocked: true,
            match_vibe: "any".to_string(),
            auto_start_vibe: None,
            suggested_vibe: None,
            suggested_by: None,
        };
        let join_fx = core.on_visit_event(VisitEvent::RoomJoined {
            room,
            peer_appearance: None,
        });
        assert_eq!(core.visit.phase, VisitSessionPhase::Visiting);
        assert!(core.guest.is_some());
        assert!(join_fx.iter().any(
            |e| matches!(e, DaemonEffect::Shell(cmd) if matches!(cmd.as_ref(), ShellCommand::AttachGuest { .. }))
        ));
        assert!(join_fx.iter().any(
            |e| matches!(e, DaemonEffect::Visit(cmd) if matches!(cmd.as_ref(), VisitCommand::SendSkin { .. }))
        ));

        // 3. Inbound v_key triggers Guest Typing Feedback badge on GuestPetState
        let vkey_fx = core.on_visit_event(VisitEvent::RemoteKeyPulse { zone: 2 });
        assert!(core
            .guest
            .as_ref()
            .expect("guest attached")
            .is_typing_badge_visible());
        assert!(vkey_fx.iter().any(|e| matches!(
            e,
            DaemonEffect::Shell(cmd)
                if matches!(
                    cmd.as_ref(),
                    ShellCommand::UpdateScene {
                        surface: SurfaceId::VisitGuest,
                        ..
                    }
                )
        )));

        // 4. Inbound v_prop -> Pure, v_bubble -> chat bubble, v_skin -> breed update, v_pet -> Love expression
        let _ = core.on_visit_event(VisitEvent::RemoteProp {
            prop: VisitWireProp::Pure,
            detach: false,
        });
        assert_eq!(core.visit.guest_prop, CompanionProp::Pure);
        assert_eq!(core.guest.as_ref().unwrap().prop, CompanionProp::Pure);

        let bubble_fx = core.on_visit_event(VisitEvent::RemoteBubble {
            text: "一起摸鱼敲代码！".to_string(),
            preset_id: None,
        });
        assert!(bubble_fx.contains(&DaemonEffect::PlaySound(SoundCue::BubblePop)));
        assert_eq!(
            core.guest
                .as_ref()
                .unwrap()
                .chat_bubble
                .as_ref()
                .map(|b| b.text.as_str()),
            Some("一起摸鱼敲代码！")
        );

        let _ = core.on_visit_event(VisitEvent::RemoteSkin {
            appearance: Some(VisitCatAppearance::from_breed("calico", None)),
        });
        assert_eq!(core.guest.as_ref().unwrap().breed, "calico");

        let pet_fx = core.on_visit_event(VisitEvent::RemotePet {
            kind: VisitPetKind::Head,
        });
        assert_eq!(core.pet.expression, PetExpression::Love);
        assert!(pet_fx.contains(&DaemonEffect::PlaySound(SoundCue::PetClick)));

        // 5. Outbound v_key from local typing, v_pet from clicking guest, v_bubble from chat, v_skin from breed change
        let type_fx = core.on_input_event(GlobalInputEvent::KeyDown {
            key_id: "f".to_string(),
            is_left_hand: true,
        });
        assert!(type_fx.contains(&DaemonEffect::PlaySound(SoundCue::TypingTap)));
        assert!(type_fx.contains(&DaemonEffect::visit(VisitCommand::SendKeyPulse { zone: 1 })));

        let click_guest_fx = core.on_wayland_event(WaylandEvent::SurfaceClicked {
            surface: SurfaceId::VisitGuest,
            zone: HitZone::Body,
        });
        assert!(
            click_guest_fx.contains(&DaemonEffect::visit(VisitCommand::SendPet {
                kind: VisitPetKind::Head,
            }))
        );

        let chat_fx = core.on_wayland_event(WaylandEvent::InlineChatSubmitted {
            surface: SurfaceId::Main,
            text: "下午好呀！".to_string(),
        });
        assert!(
            chat_fx.contains(&DaemonEffect::visit(VisitCommand::SendBubble {
                text: "下午好呀！".to_string(),
                preset_id: None,
            }))
        );

        let breed_fx = core.on_panel_command(PanelCommand::SetBreed {
            breed: "siamese".to_string(),
        });
        assert!(breed_fx.iter().any(
            |e| matches!(e, DaemonEffect::Visit(cmd) if matches!(cmd.as_ref(), VisitCommand::SendSkin { .. }))
        ));

        // 5b. Non-fatal OverlaySurfaceClosed (DPMS sleep / output unplug) keeps daemon & Visit alive!
        assert!(core
            .on_wayland_event(WaylandEvent::OverlaySurfaceClosed {
                surface: SurfaceId::Main,
            })
            .is_empty());
        assert!(core
            .on_wayland_event(WaylandEvent::OverlaySurfaceClosed {
                surface: SurfaceId::VisitGuest,
            })
            .is_empty());
        assert!(core.guest.is_some());
        assert_eq!(core.visit.phase, VisitSessionPhase::Visiting);

        // 6. PeerLeft detaches VisitGuest Overlay Surface cleanly and resets guest_prop to Cushion
        let leave_fx = core.on_visit_event(VisitEvent::PeerLeft {
            uid: "KC-9P4Q2W8".to_string(),
            nick: "糯米".to_string(),
            reason: "left".to_string(),
        });
        assert!(core.guest.is_none());
        assert_eq!(core.visit.phase, VisitSessionPhase::Idle);
        assert_eq!(core.visit.guest_prop, CompanionProp::Cushion);
        assert!(leave_fx.contains(&DaemonEffect::shell(ShellCommand::DetachGuest)));
    }

    #[test]
    fn panel_and_tray_commands_preserve_unknown_profile_fields_and_reset_position() {
        let mut core = sample_core_with_extra();
        let _ = core.on_wayland_event(WaylandEvent::OutputLogicalSizeChanged {
            width: 1440,
            height: 900,
        });

        // Drag move persists coordinates (ignoring bogus (0, 0))
        assert!(core
            .on_wayland_event(WaylandEvent::SurfaceMoved {
                surface: SurfaceId::Main,
                x: 0,
                y: 0,
            })
            .is_empty());

        let move_fx = core.on_wayland_event(WaylandEvent::SurfaceMoved {
            surface: SurfaceId::Main,
            x: 640,
            y: 420,
        });
        assert_eq!((core.settings.x, core.settings.y), (Some(640), Some(420)));
        assert!(move_fx.contains(&DaemonEffect::SaveSettings));

        // Save friend + door policy + resize panel + tray toggles
        let _ = core.on_panel_command(PanelCommand::VisitSaveFriend {
            uid: "9p4q2w8".to_string(),
            nick: Some("布偶".to_string()),
            remark: Some("搭子".to_string()),
        });
        assert_eq!(core.visit.friends.len(), 1);
        assert_eq!(core.visit.friends[0].uid, "KC-9P4Q2W8");

        let door_fx = core.on_panel_message(PanelToDaemon::SetDoorPolicy(DoorPolicy::Open));
        assert_eq!(core.door_policy, DoorPolicy::Open);
        assert!(
            door_fx.contains(&DaemonEffect::visit(VisitCommand::UpdateDoorPolicy {
                policy: VisitDoorPolicy::All,
                friend_uids: vec!["KC-9P4Q2W8".to_string()],
            }))
        );

        let _ = core.on_panel_message(PanelToDaemon::PanelResized {
            width: 480.0,
            height: 700.0,
        });
        let _ = core.on_panel_message(PanelToDaemon::SetPinned(true));
        assert_eq!(core.settings.menu_width, Some(480.0));
        assert_eq!(core.settings.menu_height, Some(700.0));
        assert!(core.settings.menu_pinned);

        let tray_lock = core.on_tray_action(TrayAction::ToggleClickThroughLock);
        assert!(core.settings.click_through_locked);
        assert!(
            tray_lock.contains(&DaemonEffect::shell(ShellCommand::SetClickThroughLocked {
                locked: true,
            }))
        );

        // Reset position clears settings.(x, y) AND snaps surface back to bottom-right (1077, 506)
        let reset_fx = core.on_tray_action(TrayAction::ResetPosition);
        assert_eq!((core.settings.x, core.settings.y), (None, None));
        assert!(
            reset_fx.contains(&DaemonEffect::shell(ShellCommand::SetPosition {
                surface: SurfaceId::Main,
                x: 1077,
                y: 506,
            }))
        );

        // Unknown Phase 2 flatten field survived every mutation losslessly!
        assert_eq!(
            core.settings.extra.get("futurePhase2Field"),
            Some(&json!({ "intact": true }))
        );
    }

    #[test]
    fn uid_friend_requests_wire_send_incoming_pending_and_reply_end_to_end() {
        use kurocat_visit::VisitIncomingFriendRequest;

        let mut core = sample_core_with_extra();

        // 1. Outbound VisitSendFriendRequest while Offline triggers Connect + SendUidFriendRequest
        let send_fx = core.on_panel_command(PanelCommand::VisitSendFriendRequest {
            target_uid: " 9p4q2w8 ".to_string(),
            note: "  一起云自习摸鱼呀  ".to_string(),
        });
        assert!(send_fx.contains(&DaemonEffect::visit(VisitCommand::Connect)));
        assert!(
            send_fx.contains(&DaemonEffect::visit(VisitCommand::SendUidFriendRequest {
                target_uid: "KC-9P4Q2W8".to_string(),
                note: "一起云自习摸鱼呀".to_string(),
            }))
        );

        // 2. Inbound UidFriendPending + UidFriendIncoming populate snapshot pending_friend_requests
        let _ = core.on_visit_event(VisitEvent::UidFriendPending {
            requests: vec![VisitIncomingFriendRequest {
                req_id: "req-1".to_string(),
                from_uid: "KC-2B3C4D5".to_string(),
                from_nick: "奶牛猫".to_string(),
                from_breed: "tuxedo".to_string(),
                note: "你好喵".to_string(),
                created_at: 1_735_000_000_000,
            }],
        });
        let _ = core.on_visit_event(VisitEvent::UidFriendIncoming(VisitIncomingFriendRequest {
            req_id: "req-2".to_string(),
            from_uid: "KC-9P4Q2W8".to_string(),
            from_nick: "糯米".to_string(),
            from_breed: "ragdoll".to_string(),
            note: "加个好友".to_string(),
            created_at: 1_735_000_005_000,
        }));
        assert_eq!(core.snapshot().visit.pending_friend_requests.len(), 2);
        assert_eq!(
            core.snapshot().visit.pending_friend_requests[0].from_uid,
            "KC-9P4Q2W8"
        );

        // 3. Accepting req-2 emits ReplyUidFriendRequest(accept: true), saves friend, updates door policy
        core.visit.connection = VisitConnectionState::Online;
        let accept_fx = core.on_panel_command(PanelCommand::VisitReplyFriendRequest {
            req_id: "req-2".to_string(),
            from_uid: "KC-9P4Q2W8".to_string(),
            accept: true,
        });
        assert!(
            accept_fx.contains(&DaemonEffect::visit(VisitCommand::ReplyUidFriendRequest {
                req_id: "req-2".to_string(),
                from_uid: "KC-9P4Q2W8".to_string(),
                accept: true,
            }))
        );
        assert!(accept_fx.contains(&DaemonEffect::SaveSettings));
        assert_eq!(core.visit.friends.len(), 1);
        assert_eq!(core.visit.friends[0].uid, "KC-9P4Q2W8");
        assert_eq!(core.visit.friends[0].nick, "糯米");
        assert_eq!(core.visit.pending_friend_requests.len(), 1);

        // 4. Declining req-1 emits ReplyUidFriendRequest(accept: false) without saving friend
        let decline_fx = core.on_panel_command(PanelCommand::VisitReplyFriendRequest {
            req_id: "req-1".to_string(),
            from_uid: "KC-2B3C4D5".to_string(),
            accept: false,
        });
        assert!(
            decline_fx.contains(&DaemonEffect::visit(VisitCommand::ReplyUidFriendRequest {
                req_id: "req-1".to_string(),
                from_uid: "KC-2B3C4D5".to_string(),
                accept: false,
            }))
        );
        assert_eq!(core.visit.friends.len(), 1);
        assert!(core.visit.pending_friend_requests.is_empty());
    }

    #[test]
    fn output_affinity_orchestrates_pin_hot_unplug_fallback_reconnect_and_auto_losslessly() {
        use kurocat_core::ipc::ConnectedOutput;
        use kurocat_core::profile::{load_settings_from_path, settings_path_in};
        use tempfile::tempdir;

        let mut core = sample_core_with_extra();
        let edp1 = ConnectedOutput {
            name: "eDP-1".to_string(),
            description: Some("Internal 14\"".to_string()),
            logical_width: 1440,
            logical_height: 900,
            scale: 2.6667,
        };
        let dp2 = ConnectedOutput {
            name: "DP-2".to_string(),
            description: Some("External 27\"".to_string()),
            logical_width: 2560,
            logical_height: 1440,
            scale: 1.5,
        };

        // 1. Wayland advertises two connected outputs with eDP-1 initially active
        let init_fx = core.on_wayland_event(WaylandEvent::OutputsChanged {
            outputs: vec![edp1.clone(), dp2.clone()],
            active_output: Some("eDP-1".to_string()),
        });
        assert_eq!(init_fx, vec![DaemonEffect::BroadcastSnapshot]);
        assert_eq!(core.snapshot().connected_outputs.len(), 2);
        assert_eq!(core.snapshot().active_output.as_deref(), Some("eDP-1"));
        assert!(!core.snapshot().is_saved_output_offline());

        // 2. Pin Output Affinity to DP-2 -> emits ShellCommand::SetOutputAffinity + SaveSettings + BroadcastSnapshot
        let pin_fx = core.on_panel_command(PanelCommand::SetOutputAffinity {
            display_id: Some("  DP-2  ".to_string()),
        });
        assert_eq!(core.settings.display_id.as_deref(), Some("DP-2"));
        assert!(
            pin_fx.contains(&DaemonEffect::shell(ShellCommand::SetOutputAffinity {
                display_id: Some("DP-2".to_string()),
            }))
        );
        assert!(pin_fx.contains(&DaemonEffect::SaveSettings));
        assert!(pin_fx.contains(&DaemonEffect::BroadcastSnapshot));

        // Verify disk round-trip writes `"displayId": "DP-2"` and preserves unknown extra fields
        let dir = tempdir().expect("temp profile dir");
        save_settings_in(dir.path(), &core.settings).expect("save pinned settings");
        let on_disk = load_settings_from_path(&settings_path_in(dir.path())).expect("reload");
        assert_eq!(on_disk.display_id.as_deref(), Some("DP-2"));
        assert_eq!(
            on_disk.extra.get("futurePhase2Field"),
            Some(&json!({ "intact": true }))
        );

        let _ = core.on_wayland_event(WaylandEvent::OutputsChanged {
            outputs: vec![edp1.clone(), dp2.clone()],
            active_output: Some("DP-2".to_string()),
        });
        assert_eq!(core.snapshot().active_output.as_deref(), Some("DP-2"));
        assert!(!core.snapshot().is_saved_output_offline());

        // 3. Hot-unplug DP-2 -> falls back to eDP-1 WITHOUT overwriting saved displayId!
        let unplug_fx = core.on_wayland_event(WaylandEvent::OutputsChanged {
            outputs: vec![edp1.clone()],
            active_output: Some("eDP-1".to_string()),
        });
        assert_eq!(unplug_fx, vec![DaemonEffect::BroadcastSnapshot]);
        assert!(
            !unplug_fx.contains(&DaemonEffect::SaveSettings),
            "hot-unplug must not overwrite saved displayId on disk"
        );
        assert_eq!(core.settings.display_id.as_deref(), Some("DP-2"));
        assert_eq!(core.snapshot().active_output.as_deref(), Some("eDP-1"));
        assert!(core.snapshot().is_saved_output_offline());

        // 4. Reconnect DP-2 -> active_output migrates back to DP-2 and clears offline indicator
        let reconnect_fx = core.on_wayland_event(WaylandEvent::OutputsChanged {
            outputs: vec![edp1.clone(), dp2.clone()],
            active_output: Some("DP-2".to_string()),
        });
        assert_eq!(reconnect_fx, vec![DaemonEffect::BroadcastSnapshot]);
        assert_eq!(core.settings.display_id.as_deref(), Some("DP-2"));
        assert_eq!(core.snapshot().active_output.as_deref(), Some("DP-2"));
        assert!(!core.snapshot().is_saved_output_offline());

        // 5. Selecting Auto clears displayId and tells WaylandShell to follow focused output
        let auto_fx = core.on_panel_command(PanelCommand::SetOutputAffinity { display_id: None });
        assert_eq!(core.settings.display_id, None);
        assert!(
            auto_fx.contains(&DaemonEffect::shell(ShellCommand::SetOutputAffinity {
                display_id: None,
            }))
        );
        assert!(auto_fx.contains(&DaemonEffect::SaveSettings));

        // 6. UpdateSettings changing display_id also emits ShellCommand::SetOutputAffinity
        let mut updated_settings = core.settings.clone();
        updated_settings.display_id = Some("eDP-1".to_string());
        let upd_fx = core.on_panel_command(PanelCommand::UpdateSettings {
            settings: Box::new(updated_settings),
        });
        assert_eq!(core.settings.display_id.as_deref(), Some("eDP-1"));
        assert!(
            upd_fx.contains(&DaemonEffect::shell(ShellCommand::SetOutputAffinity {
                display_id: Some("eDP-1".to_string()),
            }))
        );
    }

    #[test]
    fn daemon_wires_scruff_drag_shake_dizzy_five_hit_zones_mouse_clicks_and_dynamic_fps_pacing() {
        use kurocat_input::MouseBtn;

        let mut core = sample_core_with_extra();
        assert_eq!(core.pacing_tier(), FpsPacingTier::Active);
        assert_eq!(
            core.recommended_frame_interval(),
            Some(Duration::from_millis(33))
        );

        // 1. All 5 cat HitZones on Main trigger distinct CatPose reactions & audio cues
        let nose_fx = core.on_wayland_event(WaylandEvent::SurfaceClicked {
            surface: SurfaceId::Main,
            zone: HitZone::Nose,
        });
        let _ = core.on_tick(0.05);
        assert!(core.pet.pose().boop_sneeze_amount > 0.6);
        assert!(nose_fx.contains(&DaemonEffect::PlaySound(SoundCue::PetClick)));

        let chin_fx = core.on_wayland_event(WaylandEvent::SurfaceClicked {
            surface: SurfaceId::Main,
            zone: HitZone::Chin,
        });
        let _ = core.on_tick(0.08);
        assert!(core.pet.pose().chin_scratch_amount > 0.6);
        assert!(chin_fx.contains(&DaemonEffect::PlaySound(SoundCue::PetClick)));

        let tail_fx = core.on_wayland_event(WaylandEvent::SurfaceClicked {
            surface: SurfaceId::Main,
            zone: HitZone::Tail,
        });
        let _ = core.on_tick(0.05);
        assert!(core.pet.pose().tail_yowl_amount > 0.6);
        assert!(tail_fx.contains(&DaemonEffect::PlaySound(SoundCue::PetMeow)));

        let head_fx = core.on_wayland_event(WaylandEvent::SurfaceClicked {
            surface: SurfaceId::Main,
            zone: HitZone::Head,
        });
        let _ = core.on_tick(0.08);
        assert!(core.pet.pose().head_pet_amount > 0.6);
        assert!(head_fx.contains(&DaemonEffect::PlaySound(SoundCue::PetClick)));

        let body_fx = core.on_wayland_event(WaylandEvent::SurfaceClicked {
            surface: SurfaceId::Main,
            zone: HitZone::Body,
        });
        let _ = core.on_tick(0.04);
        assert!(core.pet.pose().squash > 0.08);
        assert!(body_fx.contains(&DaemonEffect::PlaySound(SoundCue::PetClick)));

        // 2. Global mouse button click triggers mouse_click_impulse and subtle click audio cue
        let click_fx = core.on_input_event(GlobalInputEvent::MouseButton {
            button: MouseBtn::Left,
            pressed: true,
        });
        assert!(click_fx.contains(&DaemonEffect::PlaySound(SoundCue::MouseClick)));
        let _ = core.on_tick(0.02);
        assert!(core.pet.pose().mouse_click_impulse > 0.5);

        // Button release and paused state do not trigger click cue or reset impulse
        assert!(core
            .on_input_event(GlobalInputEvent::MouseButton {
                button: MouseBtn::Left,
                pressed: false,
            })
            .is_empty());
        let _ = core.on_panel_command(PanelCommand::SetPaused { paused: true });
        assert!(core
            .on_input_event(GlobalInputEvent::MouseButton {
                button: MouseBtn::Right,
                pressed: true,
            })
            .is_empty());
        let _ = core.on_panel_command(PanelCommand::SetPaused { paused: false });

        // 3. Wayland drag start -> rapid back-and-forth shake -> drag end triggers scruff, dizzy, and landing bounce
        let _ = core.on_wayland_event(WaylandEvent::SurfaceDragStarted {
            surface: SurfaceId::Main,
        });
        for dir in [1.0_f32, -1.0, 1.0, -1.0, 1.0] {
            for _ in 0..3 {
                let _ = core.on_wayland_event(WaylandEvent::SurfaceDragged {
                    surface: SurfaceId::Main,
                    vx: dir * 1300.0,
                    vy: 0.0,
                });
                let _ = core.on_tick(0.03);
            }
        }
        assert!(core.pet.pose().scruff_amount > 0.6);
        assert!(core.pet.pose().dizzy_amount > 0.65);

        let _ = core.on_wayland_event(WaylandEvent::SurfaceDragEnded {
            surface: SurfaceId::Main,
        });
        let _ = core.on_tick(0.06);
        assert!(!core.pet.rig.is_dragging);

        // 4. Multi-tier FPS pacing steps down automatically over idle periods:
        // Active (33ms) -> Idle (66ms) -> Sleep (250ms) -> DeepSleepStatic (None)
        let mut saw_idle = false;
        let mut saw_sleep = false;
        for _ in 0..950 {
            let _ = core.on_tick(0.1);
            match core.recommended_frame_interval() {
                Some(d) if d == Duration::from_millis(66) => saw_idle = true,
                Some(d) if d == Duration::from_millis(250) => saw_sleep = true,
                _ => {}
            }
        }
        assert!(
            saw_idle,
            "expected daemon pacing to step down to Idle (66ms)"
        );
        assert!(
            saw_sleep,
            "expected daemon pacing to step down to Sleep (250ms)"
        );
        assert_eq!(core.pacing_tier(), FpsPacingTier::DeepSleepStatic);
        assert_eq!(core.recommended_frame_interval(), None);

        // Wakes immediately back to Active (33ms) on input
        let _ = core.on_input_event(GlobalInputEvent::KeyDown {
            key_id: "j".to_string(),
            is_left_hand: false,
        });
        assert_eq!(
            core.recommended_frame_interval(),
            Some(Duration::from_millis(33))
        );
    }

    #[test]
    fn compositor_awareness_hides_and_restores_at_0_fps_preserving_position_display_id_and_visit_guest(
    ) {
        use kurocat_core::profile::{load_settings_from_path, settings_path_in};
        use std::collections::{BTreeMap, BTreeSet};
        use tempfile::tempdir;

        let mut core = sample_core_with_extra();
        core.settings.x = Some(720);
        core.settings.y = Some(460);
        core.settings.display_id = Some("eDP-1".to_string());
        core.settings.yield_on_fullscreen = true;

        let edp1 = ConnectedOutput {
            name: "eDP-1".to_string(),
            description: Some("Internal".to_string()),
            logical_width: 1440,
            logical_height: 900,
            scale: 2.6667,
        };
        let dp2 = ConnectedOutput {
            name: "DP-2".to_string(),
            description: Some("External".to_string()),
            logical_width: 2560,
            logical_height: 1440,
            scale: 1.5,
        };
        let _ = core.on_wayland_event(WaylandEvent::OutputsChanged {
            outputs: vec![edp1.clone(), dp2.clone()],
            active_output: Some("eDP-1".to_string()),
        });
        assert!(!core.snapshot().compositor_awareness_active);

        // 1. Niri socket connects (no hide conditions active) -> broadcasts compositor_awareness_active=true
        let boot_fx = core.on_compositor_event(CompositorAwarenessState {
            available: true,
            overview_open: false,
            fullscreen_outputs: BTreeSet::new(),
            focused_app_id: Some("foot".to_string()),
            active_output_app_ids: BTreeMap::from([(
                "eDP-1".to_string(),
                vec!["foot".to_string()],
            )]),
        });
        assert!(core.snapshot().compositor_awareness_active);
        assert!(!core.is_compositor_hidden());
        assert_eq!(boot_fx, vec![DaemonEffect::BroadcastSnapshot]);

        // 2. Fullscreen on OTHER monitor (DP-2) does NOT hide pet pinned on eDP-1
        let other_fs_fx = core.on_compositor_event(CompositorAwarenessState {
            available: true,
            overview_open: false,
            fullscreen_outputs: BTreeSet::from(["DP-2".to_string()]),
            focused_app_id: Some("foot".to_string()),
            active_output_app_ids: BTreeMap::from([
                ("eDP-1".to_string(), vec!["foot".to_string()]),
                ("DP-2".to_string(), vec!["mpv".to_string()]),
            ]),
        });
        assert!(other_fs_fx.is_empty());
        assert!(!core.is_compositor_hidden());
        assert!(
            !core.on_tick(0.033).is_empty(),
            "visible pet must tick normally"
        );

        // 2b. Fullscreen on active output when yield_on_fullscreen=false stays visible until yield_on_fullscreen is enabled
        core.settings.yield_on_fullscreen = false;
        let no_yield_fx = core.on_compositor_event(CompositorAwarenessState {
            available: true,
            overview_open: false,
            fullscreen_outputs: BTreeSet::from(["eDP-1".to_string()]),
            focused_app_id: Some("mpv".to_string()),
            active_output_app_ids: BTreeMap::from([("eDP-1".to_string(), vec!["mpv".to_string()])]),
        });
        assert!(no_yield_fx.is_empty());
        assert!(!core.is_compositor_hidden());

        // Enabling yield_on_fullscreen via UpdateSettings while eDP-1 is already fullscreen hides immediately!
        let mut enable_yield = core.settings.clone();
        enable_yield.yield_on_fullscreen = true;
        let fs_hide_fx = core.on_panel_command(PanelCommand::UpdateSettings {
            settings: Box::new(enable_yield),
        });
        assert!(core.is_compositor_hidden());
        assert!(
            fs_hide_fx.contains(&DaemonEffect::shell(ShellCommand::SetSurfaceVisible {
                surface: SurfaceId::Main,
                visible: false,
            }))
        );

        // Zero render ticks (0 FPS) and suspended dynamic tick interval while hidden!
        assert_eq!(
            core.recommended_frame_interval(),
            None,
            "dynamic tick interval must suspend while hidden by Compositor Awareness"
        );
        let _ = core.on_input_event(GlobalInputEvent::KeyDown {
            key_id: "k".to_string(),
            is_left_hand: false,
        });
        let _ = core.on_input_event(GlobalInputEvent::KeyUp {
            key_id: "k".to_string(),
        });
        assert_eq!(
            core.recommended_frame_interval(),
            None,
            "dynamic tick interval must stay suspended while hidden even during global input"
        );
        assert!(
            core.on_tick(0.033).is_empty(),
            "daemon must skip all render ticks at 0 FPS while hidden"
        );

        // If a Visit guest joins while hidden, VisitGuest is ALSO immediately hidden at 0 FPS!
        let room = VisitRoomInfo {
            room_id: "room-niri".to_string(),
            role: VisitRoomRole::Host,
            mode: VisitHubMode::Desk,
            peer: VisitPeerProfile {
                uid: "KC-9P4Q2W8".to_string(),
                nick: "糯米".to_string(),
                breed: "ragdoll".to_string(),
            },
            matched: false,
            anonymous: false,
            free_chat_unlocked: true,
            match_vibe: "any".to_string(),
            auto_start_vibe: None,
            suggested_vibe: None,
            suggested_by: None,
        };
        let join_while_hidden_fx = core.on_visit_event(VisitEvent::RoomJoined {
            room,
            peer_appearance: None,
        });
        assert!(
            join_while_hidden_fx.iter().any(|e| matches!(
                e,
                DaemonEffect::Shell(cmd)
                    if matches!(cmd.as_ref(), ShellCommand::AttachGuest { visible: false, .. })
            )),
            "AttachGuest while hidden must pass visible: false directly"
        );
        assert!(
            !join_while_hidden_fx.contains(&DaemonEffect::shell(
                ShellCommand::SetSurfaceVisible {
                    surface: SurfaceId::VisitGuest,
                    visible: false,
                }
            )),
            "AttachGuest with visible: false must not emit transient map + SetSurfaceVisible(false)"
        );
        assert!(core.on_tick(0.033).is_empty());

        // 4. Clearing fullscreen restores BOTH Main and VisitGuest without losing saved (x, y) or displayId!
        let fs_restore_fx = core.on_compositor_event(CompositorAwarenessState {
            available: true,
            overview_open: false,
            fullscreen_outputs: BTreeSet::new(),
            focused_app_id: Some("foot".to_string()),
            active_output_app_ids: BTreeMap::from([(
                "eDP-1".to_string(),
                vec!["foot".to_string()],
            )]),
        });
        assert!(!core.is_compositor_hidden());
        assert!(
            fs_restore_fx.contains(&DaemonEffect::shell(ShellCommand::SetSurfaceVisible {
                surface: SurfaceId::Main,
                visible: true,
            }))
        );
        assert!(
            fs_restore_fx.contains(&DaemonEffect::shell(ShellCommand::SetSurfaceVisible {
                surface: SurfaceId::VisitGuest,
                visible: true,
            }))
        );
        assert_eq!((core.settings.x, core.settings.y), (Some(720), Some(460)));
        assert_eq!(core.settings.display_id.as_deref(), Some("eDP-1"));
        assert_eq!(
            core.recommended_frame_interval(),
            Some(Duration::from_millis(33)),
            "dynamic tick interval must restore cleanly on unhide"
        );
        assert!(
            !core.on_tick(0.033).is_empty(),
            "render ticks resume on restore"
        );

        // 5. Niri Overview open hides by default (hideOnNiriOverview=true), and toggling it off via PanelCommand restores immediately
        let ov_hide_fx = core.on_compositor_event(CompositorAwarenessState {
            available: true,
            overview_open: true,
            fullscreen_outputs: BTreeSet::new(),
            focused_app_id: None,
            active_output_app_ids: BTreeMap::new(),
        });
        assert!(core.is_compositor_hidden());
        assert!(
            ov_hide_fx.contains(&DaemonEffect::shell(ShellCommand::SetSurfaceVisible {
                surface: SurfaceId::Main,
                visible: false,
            }))
        );
        assert!(
            ov_hide_fx.contains(&DaemonEffect::shell(ShellCommand::SetSurfaceVisible {
                surface: SurfaceId::VisitGuest,
                visible: false,
            }))
        );

        // Configure hideOnNiriOverview=false + niriHideAppIds=["Steam_App_730", "OBS"] via SetNiriAwarenessConfig
        let cfg_fx = core.on_panel_command(PanelCommand::SetNiriAwarenessConfig {
            hide_on_overview: false,
            hide_app_ids: vec!["Steam_App_730".to_string(), "OBS".to_string()],
        });
        assert!(
            !core.is_compositor_hidden(),
            "disabling hideOnNiriOverview while in Overview must restore immediately"
        );
        assert!(
            cfg_fx.contains(&DaemonEffect::shell(ShellCommand::SetSurfaceVisible {
                surface: SurfaceId::Main,
                visible: true,
            }))
        );
        assert!(cfg_fx.contains(&DaemonEffect::SaveSettings));

        // 6. Case-insensitive niriHideAppIds match hides on focused window, and restores on focus switch
        let app_hide_fx = core.on_compositor_event(CompositorAwarenessState {
            available: true,
            overview_open: false,
            fullscreen_outputs: BTreeSet::new(),
            focused_app_id: Some("steam_app_730".to_string()),
            active_output_app_ids: BTreeMap::from([(
                "eDP-1".to_string(),
                vec!["steam_app_730".to_string()],
            )]),
        });
        assert!(core.is_compositor_hidden());
        assert!(
            app_hide_fx.contains(&DaemonEffect::shell(ShellCommand::SetSurfaceVisible {
                surface: SurfaceId::Main,
                visible: false,
            }))
        );

        // 6b. Unfocused hidden app active on DP-2 hides pet only when pet is on DP-2, not when on eDP-1
        let unfocused_dp2_obs = core.on_compositor_event(CompositorAwarenessState {
            available: true,
            overview_open: false,
            fullscreen_outputs: BTreeSet::new(),
            focused_app_id: Some("foot".to_string()),
            active_output_app_ids: BTreeMap::from([
                ("eDP-1".to_string(), vec!["foot".to_string()]),
                ("DP-2".to_string(), vec!["obs".to_string()]),
            ]),
        });
        assert!(
            !core.is_compositor_hidden(),
            "OBS on DP-2 must not hide pet while pet is on eDP-1 and foot is focused"
        );
        assert!(unfocused_dp2_obs.contains(&DaemonEffect::shell(
            ShellCommand::SetSurfaceVisible {
                surface: SurfaceId::Main,
                visible: true,
            }
        )));

        // Moving active_output to DP-2 hides pet because OBS is active on DP-2!
        let move_to_dp2 = core.on_wayland_event(WaylandEvent::OutputsChanged {
            outputs: vec![edp1, dp2],
            active_output: Some("DP-2".to_string()),
        });
        assert!(core.is_compositor_hidden());
        assert!(
            move_to_dp2.contains(&DaemonEffect::shell(ShellCommand::SetSurfaceVisible {
                surface: SurfaceId::Main,
                visible: false,
            }))
        );

        // 7. Non-Niri / socket disconnect (available=false) immediately restores visibility so pet is never stuck hidden
        let disconnect_fx = core.on_compositor_event(CompositorAwarenessState::unavailable());
        assert!(!core.snapshot().compositor_awareness_active);
        assert!(!core.is_compositor_hidden());
        assert!(
            disconnect_fx.contains(&DaemonEffect::shell(ShellCommand::SetSurfaceVisible {
                surface: SurfaceId::Main,
                visible: true,
            }))
        );
        assert!(disconnect_fx.contains(&DaemonEffect::BroadcastSnapshot));

        // 8. Verify settings.json lossless persistence (no Visit wire changes, extra fields preserved)
        let dir = tempdir().expect("temp profile dir");
        save_settings_in(dir.path(), &core.settings).expect("save settings");
        let reloaded = load_settings_from_path(&settings_path_in(dir.path())).expect("reload");
        assert!(!reloaded.hide_on_niri_overview());
        assert_eq!(reloaded.niri_hide_app_ids(), vec!["Steam_App_730", "OBS"]);
        assert_eq!(
            reloaded.extra.get("futurePhase2Field"),
            Some(&json!({ "intact": true }))
        );
    }

    #[test]
    fn desk_settings_update_live_scene_bubbles_visit_skin_and_round_trip_losslessly() {
        use kurocat_core::profile::{load_settings_from_path, settings_path_in};
        use tempfile::tempdir;

        let mut core = sample_core_with_extra();
        core.settings.extra.insert(
            "catNameTags".to_string(),
            json!({
                "black": { "hidden": false, "name": "小黑", "material": "gold" }
            }),
        );
        core.visit.phase = VisitSessionPhase::Visiting;

        // Mutate all desk settings as PanelModel does via UpdateSettings
        let mut next = core.settings.clone();
        next.trackpad_enabled = true;
        next.show_key_bubbles = false;
        next.set_desk_peripherals_hidden(true);
        next.set_collar_color(CollarColor::Red);
        assert!(next.set_cat_name_tag_name("black", "煤球大王"));

        let fx = core.on_panel_command(PanelCommand::UpdateSettings {
            settings: Box::new(next),
        });
        assert!(fx.contains(&DaemonEffect::SaveSettings));
        assert!(fx.contains(&DaemonEffect::BroadcastSnapshot));
        assert!(
            fx.iter().any(|e| matches!(
                e,
                DaemonEffect::Visit(cmd) if matches!(cmd.as_ref(), VisitCommand::SendSkin { .. })
            )),
            "changing collarColor/catNameTags during active Visit must sync v_skin"
        );

        // PetState::show_key_bubbles updated live -> typing spawns zero key_bubbles
        assert!(!core.pet.show_key_bubbles);
        let _ = core.on_input_event(GlobalInputEvent::KeyDown {
            key_id: "a".to_string(),
            is_left_hand: true,
        });
        assert!(core.pet.key_bubbles.is_empty());

        // MainPetScene reflects pure mode, trackpad, collar, and updated name tag
        match core.build_main_scene() {
            RenderScene::Main(main) => {
                assert!(main.trackpad_enabled);
                assert!(main.desk_peripherals_hidden);
                assert!(!main.show_key_bubbles);
                assert_eq!(main.collar_color, CollarColor::Red);
                assert_eq!(main.name_tag.as_deref(), Some("煤球大王"));
            }
            other => panic!("expected Main scene, got {other:?}"),
        }

        // Lossless Drop-In Profile disk round-trip preserves material="gold" and futurePhase2Field
        let dir = tempdir().expect("temp profile dir");
        save_settings_in(dir.path(), &core.settings).expect("save settings");
        let reloaded = load_settings_from_path(&settings_path_in(dir.path())).expect("reload");
        assert!(reloaded.trackpad_enabled);
        assert!(reloaded.desk_peripherals_hidden());
        assert!(!reloaded.show_key_bubbles);
        assert_eq!(reloaded.collar_color(), CollarColor::Red);
        assert_eq!(reloaded.cat_name_tag_name("black"), "煤球大王");
        assert_eq!(
            reloaded.extra["catNameTags"]["black"]["material"],
            json!("gold")
        );
        assert_eq!(
            reloaded.extra.get("futurePhase2Field"),
            Some(&json!({ "intact": true }))
        );
    }

    #[test]
    fn hover_fade_mode_smoothly_fades_and_restores_main_and_guest_surfaces_keeping_interaction() {
        let mut core = sample_core_with_extra();
        core.settings.opacity = 0.8;
        core.pet.apply_profile(&core.settings);

        // Attach a guest cat as well
        let room = VisitRoomInfo {
            room_id: "room-hover".to_string(),
            role: VisitRoomRole::Host,
            mode: VisitHubMode::Desk,
            peer: VisitPeerProfile {
                uid: "KC-9P4Q2W8".to_string(),
                nick: "糯米".to_string(),
                breed: "ragdoll".to_string(),
            },
            matched: false,
            anonymous: false,
            free_chat_unlocked: true,
            match_vibe: "any".to_string(),
            auto_start_vibe: None,
            suggested_vibe: None,
            suggested_by: None,
        };
        let _ = core.on_visit_event(VisitEvent::RoomJoined {
            room,
            peer_appearance: None,
        });

        // 1. Default hoverFadeMode is off -> hovering Main or VisitGuest does not dim opacity
        assert!(!core.settings.hover_fade_enabled());
        let _ = core.on_wayland_event(WaylandEvent::PointerMoved {
            surface: SurfaceId::Main,
            logical_x: 120.0,
            logical_y: 140.0,
        });
        let _ = core.on_tick(0.2);
        assert!((core.effective_main_opacity() - 0.8).abs() < 1e-4);
        let _ = core.on_wayland_event(WaylandEvent::PointerLeft {
            surface: SurfaceId::Main,
        });

        // 2. Enable hoverFadeMode -> persists official "hoverFadeMode": "locked" in extra
        let en_fx = core.on_panel_command(PanelCommand::SetHoverFadeMode { enabled: true });
        assert!(core.settings.hover_fade_enabled());
        assert_eq!(
            core.settings.extra.get("hoverFadeMode"),
            Some(&json!("locked"))
        );
        assert!(en_fx.contains(&DaemonEffect::SaveSettings));
        assert!(en_fx.contains(&DaemonEffect::BroadcastSnapshot));

        // 3. Even if settled in DeepSleepStatic, PointerMoved wakes pacing to Active to animate fade
        for _ in 0..950 {
            let _ = core.on_tick(0.1);
        }
        assert_eq!(core.pacing_tier(), FpsPacingTier::DeepSleepStatic);

        let _ = core.on_wayland_event(WaylandEvent::PointerMoved {
            surface: SurfaceId::Main,
            logical_x: 150.0,
            logical_y: 160.0,
        });
        assert_eq!(core.pacing_tier(), FpsPacingTier::Active);

        // First tick steps smoothly (intermediate opacity, not an abrupt snap!)
        let _ = core.on_tick(0.033);
        let mid_opacity = core.effective_main_opacity();
        assert!(
            mid_opacity < 0.78 && mid_opacity > 0.25,
            "expected smooth intermediate hover-fade opacity, got {mid_opacity}"
        );

        // Continued ticks converge smoothly to ~0.25 * 0.8 = 0.20, while click_through_locked stays false!
        for _ in 0..20 {
            let _ = core.on_tick(0.033);
        }
        assert!(
            (core.effective_main_opacity() - 0.20).abs() < 0.01,
            "expected ~0.20 effective opacity (0.8 * 0.25), got {}",
            core.effective_main_opacity()
        );
        assert!(!core.settings.click_through_locked);
        match core.build_main_scene() {
            RenderScene::Main(scene) => assert!((scene.pet.opacity - 0.20).abs() < 0.01),
            other => panic!("expected Main scene, got {other:?}"),
        }

        // PointerLeft smoothly restores back to 0.8
        let _ = core.on_wayland_event(WaylandEvent::PointerLeft {
            surface: SurfaceId::Main,
        });
        let _ = core.on_tick(0.033);
        assert!(core.effective_main_opacity() > 0.22 && core.effective_main_opacity() < 0.78);
        for _ in 0..20 {
            let _ = core.on_tick(0.033);
        }
        assert!((core.effective_main_opacity() - 0.80).abs() < 0.01);

        // 4. Hovering VisitGuest also smoothly dims GuestPetScene to ~25% multiplier and restores on PointerLeft
        let _ = core.on_wayland_event(WaylandEvent::PointerMoved {
            surface: SurfaceId::VisitGuest,
            logical_x: 140.0,
            logical_y: 150.0,
        });
        for _ in 0..20 {
            let _ = core.on_tick(0.033);
        }
        assert!((core.effective_guest_opacity() - 0.20).abs() < 0.01);
        match core.build_guest_scene(core.guest.as_ref().unwrap()) {
            RenderScene::Guest(scene) => assert!((scene.opacity - 0.20).abs() < 0.01),
            other => panic!("expected Guest scene, got {other:?}"),
        }
        let _ = core.on_wayland_event(WaylandEvent::PointerLeft {
            surface: SurfaceId::VisitGuest,
        });
        for _ in 0..20 {
            let _ = core.on_tick(0.033);
        }
        assert!((core.effective_guest_opacity() - 0.80).abs() < 0.01);
    }

    #[test]
    fn idle_purr_triggers_on_head_chin_petting_and_dozing_only_when_enabled_and_unmuted() {
        let mut core = sample_core_with_extra();
        assert!(!core.settings.idle_purr_enabled);

        // 1. Disabled by default: Head / Chin petting and Sleepy dozing never emit SoundCue::Purr
        let head_off = core.on_wayland_event(WaylandEvent::SurfaceClicked {
            surface: SurfaceId::Main,
            zone: HitZone::Head,
        });
        assert!(!head_off.contains(&DaemonEffect::PlaySound(SoundCue::Purr)));

        let _ = core.on_panel_command(PanelCommand::SetExpression {
            expression: PetExpression::Sleepy,
        });
        let tick_off = core.on_tick(0.1);
        assert!(!tick_off.contains(&DaemonEffect::PlaySound(SoundCue::Purr)));
        let _ = core.on_panel_command(PanelCommand::SetExpression {
            expression: PetExpression::Neutral,
        });

        // 2. Enable idle_purr_enabled via SetSoundConfig
        let _ = core.on_panel_command(PanelCommand::SetSoundConfig {
            sound_enabled: true,
            typing_sound_enabled: true,
            idle_purr_enabled: true,
            sound_muted: false,
            sound_volume: 0.8,
        });

        // Head & Chin petting emit Purr; Nose & Tail do NOT emit Purr
        let head_on = core.on_wayland_event(WaylandEvent::SurfaceClicked {
            surface: SurfaceId::Main,
            zone: HitZone::Head,
        });
        assert!(head_on.contains(&DaemonEffect::PlaySound(SoundCue::Purr)));

        let chin_on = core.on_wayland_event(WaylandEvent::SurfaceClicked {
            surface: SurfaceId::Main,
            zone: HitZone::Chin,
        });
        assert!(chin_on.contains(&DaemonEffect::PlaySound(SoundCue::Purr)));

        let nose_on = core.on_wayland_event(WaylandEvent::SurfaceClicked {
            surface: SurfaceId::Main,
            zone: HitZone::Nose,
        });
        assert!(!nose_on.contains(&DaemonEffect::PlaySound(SoundCue::Purr)));

        let tail_on = core.on_wayland_event(WaylandEvent::SurfaceClicked {
            surface: SurfaceId::Main,
            zone: HitZone::Tail,
        });
        assert!(!tail_on.contains(&DaemonEffect::PlaySound(SoundCue::Purr)));

        // 3. Dozing (idle -> sleep loaf) emits Purr on cooldown without spamming every tick
        let mut purr_ticks = 0_usize;
        for _ in 0..350 {
            let fx = core.on_tick(0.1);
            if fx.contains(&DaemonEffect::PlaySound(SoundCue::Purr)) {
                purr_ticks += 1;
            }
        }
        assert!(
            (1..=3).contains(&purr_ticks),
            "expected gentle periodic purr during dozing (1..=3 times over 26..35s), got {purr_ticks}"
        );

        // 4. Muting suppresses Purr even when idle_purr_enabled is true
        let _ = core.on_panel_command(PanelCommand::SetSoundConfig {
            sound_enabled: true,
            typing_sound_enabled: true,
            idle_purr_enabled: true,
            sound_muted: true,
            sound_volume: 0.8,
        });
        let muted_head = core.on_wayland_event(WaylandEvent::SurfaceClicked {
            surface: SurfaceId::Main,
            zone: HitZone::Head,
        });
        assert!(!muted_head.contains(&DaemonEffect::PlaySound(SoundCue::Purr)));
    }

    #[test]
    fn autostart_command_emits_sync_autostart_and_persists_losslessly() {
        use kurocat_core::profile::{load_settings_from_path, settings_path_in};
        use tempfile::tempdir;

        let mut core = sample_core_with_extra();
        assert!(!core.settings.autostart_enabled());

        let on_fx = core.on_panel_command(PanelCommand::SetAutostart { enabled: true });
        assert!(core.settings.autostart_enabled());
        assert!(on_fx.contains(&DaemonEffect::SyncAutostart(true)));
        assert!(on_fx.contains(&DaemonEffect::SaveSettings));
        assert!(on_fx.contains(&DaemonEffect::BroadcastSnapshot));

        let dir = tempdir().expect("temp profile dir");
        save_settings_in(dir.path(), &core.settings).expect("save settings");
        let on_disk = load_settings_from_path(&settings_path_in(dir.path())).expect("reload");
        assert!(on_disk.autostart_enabled());
        assert_eq!(
            on_disk.extra.get("futurePhase2Field"),
            Some(&json!({ "intact": true }))
        );

        let off_fx = core.on_panel_command(PanelCommand::SetAutostart { enabled: false });
        assert!(!core.settings.autostart_enabled());
        assert!(off_fx.contains(&DaemonEffect::SyncAutostart(false)));
    }

    #[test]
    fn guest_surface_clicks_trigger_local_visual_reactions_and_open_inline_chat_on_guest_surface() {
        let mut core = sample_core_with_extra();
        let room = VisitRoomInfo {
            room_id: "room-guest-ux".to_string(),
            role: VisitRoomRole::Host,
            mode: VisitHubMode::Desk,
            peer: VisitPeerProfile {
                uid: "KC-9P4Q2W8".to_string(),
                nick: "糯米".to_string(),
                breed: "ragdoll".to_string(),
            },
            matched: false,
            anonymous: false,
            free_chat_unlocked: true,
            match_vibe: "any".to_string(),
            auto_start_vibe: None,
            suggested_vibe: None,
            suggested_by: None,
        };
        let _ = core.on_visit_event(VisitEvent::RoomJoined {
            room,
            peer_appearance: None,
        });

        // 1. Nose boop -> SendBoop (v_boop), Chin scratch -> SendPet(Chin), Tail poke -> SendTail(escalated: false), Head pet -> SendPet(Head)
        let nose_fx = core.on_wayland_event(WaylandEvent::SurfaceClicked {
            surface: SurfaceId::VisitGuest,
            zone: HitZone::Nose,
        });
        let _ = core.on_tick(0.05);
        assert!(core.guest.as_ref().unwrap().pose().boop_sneeze_amount > 0.6);
        assert!(nose_fx.contains(&DaemonEffect::visit(VisitCommand::SendBoop)));
        assert!(
            !nose_fx.contains(&DaemonEffect::visit(VisitCommand::SendPet {
                kind: VisitPetKind::Chin,
            }))
        );

        let chin_fx = core.on_wayland_event(WaylandEvent::SurfaceClicked {
            surface: SurfaceId::VisitGuest,
            zone: HitZone::Chin,
        });
        let _ = core.on_tick(0.08);
        assert!(core.guest.as_ref().unwrap().pose().chin_scratch_amount > 0.6);
        assert!(
            chin_fx.contains(&DaemonEffect::visit(VisitCommand::SendPet {
                kind: VisitPetKind::Chin,
            }))
        );

        let tail_fx = core.on_wayland_event(WaylandEvent::SurfaceClicked {
            surface: SurfaceId::VisitGuest,
            zone: HitZone::Tail,
        });
        let _ = core.on_tick(0.05);
        assert!(core.guest.as_ref().unwrap().pose().tail_yowl_amount > 0.6);
        assert!(
            tail_fx.contains(&DaemonEffect::visit(VisitCommand::SendTail {
                escalated: false,
            }))
        );
        assert!(
            !tail_fx.contains(&DaemonEffect::visit(VisitCommand::SendPet {
                kind: VisitPetKind::Chin,
            }))
        );

        let head_fx = core.on_wayland_event(WaylandEvent::SurfaceClicked {
            surface: SurfaceId::VisitGuest,
            zone: HitZone::Head,
        });
        let _ = core.on_tick(0.08);
        assert!(core.guest.as_ref().unwrap().pose().head_pet_amount > 0.6);
        assert!(
            head_fx.contains(&DaemonEffect::visit(VisitCommand::SendPet {
                kind: VisitPetKind::Head,
            }))
        );

        // 2. Clicking Keyboard or NameTag on VisitGuest opens inline chat on SurfaceId::VisitGuest (NOT Main!)
        for zone in [HitZone::Keyboard, HitZone::NameTag] {
            let chat_fx = core.on_wayland_event(WaylandEvent::SurfaceClicked {
                surface: SurfaceId::VisitGuest,
                zone,
            });
            assert!(
                chat_fx.contains(&DaemonEffect::shell(ShellCommand::SetInlineChat {
                    surface: SurfaceId::VisitGuest,
                    active: true,
                })),
                "expected clicking {zone:?} on VisitGuest to open inline chat on VisitGuest, got {chat_fx:?}"
            );
            assert!(
                !chat_fx.contains(&DaemonEffect::shell(ShellCommand::SetInlineChat {
                    surface: SurfaceId::Main,
                    active: true,
                }))
            );
        }

        // While clicking NameTag on Main continues opening inline chat on SurfaceId::Main
        let main_chat_fx = core.on_wayland_event(WaylandEvent::SurfaceClicked {
            surface: SurfaceId::Main,
            zone: HitZone::NameTag,
        });
        assert!(
            main_chat_fx.contains(&DaemonEffect::shell(ShellCommand::SetInlineChat {
                surface: SurfaceId::Main,
                active: true,
            }))
        );
    }

    #[test]
    fn tray_actions_orchestrate_show_hide_mute_breed_expression_while_right_click_opens_panel() {
        let mut core = sample_core_with_extra();

        // Right-clicking pet Overlay Surface opens in-daemon xdg_popup Pet Context Menu,
        // while TrayAction::OpenPanel opens the Panel Process.
        let right_click_fx = core.on_wayland_event(WaylandEvent::ContextMenuRequested {
            surface: SurfaceId::Main,
            x: 160.0,
            y: 170.0,
            serial: 42,
        });
        assert!(right_click_fx.iter().any(|fx| matches!(
            fx,
            DaemonEffect::Shell(cmd) if matches!(cmd.as_ref(), ShellCommand::OpenContextMenu { surface: SurfaceId::Main, serial: 42, .. })
        )));
        assert_eq!(
            core.on_tray_action(TrayAction::OpenPanel),
            vec![DaemonEffect::open_panel()]
        );

        // Attach a guest to verify Show/Hide unmaps & restores both Main and VisitGuest at 0 FPS
        let room = VisitRoomInfo {
            room_id: "room-tray".to_string(),
            role: VisitRoomRole::Host,
            mode: VisitHubMode::Desk,
            peer: VisitPeerProfile {
                uid: "KC-9P4Q2W8".to_string(),
                nick: "糯米".to_string(),
                breed: "ragdoll".to_string(),
            },
            matched: false,
            anonymous: false,
            free_chat_unlocked: true,
            match_vibe: "any".to_string(),
            auto_start_vibe: None,
            suggested_vibe: None,
            suggested_by: None,
        };
        let _ = core.on_visit_event(VisitEvent::RoomJoined {
            room,
            peer_appearance: None,
        });

        // 1. TogglePetVisible hides Main & VisitGuest and drops pacing to 0 FPS (DeepSleepStatic)
        let hide_fx = core.on_tray_action(TrayAction::TogglePetVisible);
        assert!(!core.pet_visible);
        assert!(!core.snapshot().pet_visible);
        assert_eq!(core.pacing_tier(), FpsPacingTier::DeepSleepStatic);
        assert_eq!(core.recommended_frame_interval(), None);
        assert!(
            hide_fx.contains(&DaemonEffect::shell(ShellCommand::SetSurfaceVisible {
                surface: SurfaceId::Main,
                visible: false,
            }))
        );
        assert!(
            hide_fx.contains(&DaemonEffect::shell(ShellCommand::SetSurfaceVisible {
                surface: SurfaceId::VisitGuest,
                visible: false,
            }))
        );

        let show_fx = core.on_tray_action(TrayAction::TogglePetVisible);
        assert!(core.pet_visible);
        assert!(
            show_fx.contains(&DaemonEffect::shell(ShellCommand::SetSurfaceVisible {
                surface: SurfaceId::Main,
                visible: true,
            }))
        );
        assert!(
            show_fx.contains(&DaemonEffect::shell(ShellCommand::SetSurfaceVisible {
                surface: SurfaceId::VisitGuest,
                visible: true,
            }))
        );

        // 2. ToggleMuted flips sound_muted, syncs AudioConfig, and saves settings
        assert!(!core.settings.sound_muted);
        let mute_fx = core.on_tray_action(TrayAction::ToggleMuted);
        assert!(core.settings.sound_muted);
        assert!(TrayState::from_snapshot(&core.snapshot()).sound_muted);
        assert!(mute_fx.iter().any(|e| matches!(
            e,
            DaemonEffect::SyncAudioConfig(cfg) if cfg.sound_muted
        )));
        assert!(mute_fx.contains(&DaemonEffect::SaveSettings));

        // 3. CycleBreed & SetBreed update breed, profile, and Visit v_skin
        let cycle_breed_fx = core.on_tray_action(TrayAction::CycleBreed);
        assert_eq!(core.settings.cat_breed, "ragdoll");
        assert!(cycle_breed_fx.contains(&DaemonEffect::SaveSettings));

        let set_breed_fx = core.on_tray_action(TrayAction::SetBreed("siamese"));
        assert_eq!(core.settings.cat_breed, "siamese");
        assert!(set_breed_fx.iter().any(
            |e| matches!(e, DaemonEffect::Visit(cmd) if matches!(cmd.as_ref(), VisitCommand::SendSkin { .. }))
        ));

        // 4. CycleExpression & SetExpression update active expression and broadcast snapshot
        let cycle_expr_fx = core.on_tray_action(TrayAction::CycleExpression);
        assert_eq!(core.pet.expression, PetExpression::Happy);
        assert_eq!(core.snapshot().active_expression, PetExpression::Happy);
        assert!(cycle_expr_fx.contains(&DaemonEffect::BroadcastSnapshot));

        let _ = core.on_tray_action(TrayAction::SetExpression(PetExpression::Wink));
        assert_eq!(core.pet.expression, PetExpression::Wink);
        assert_eq!(
            TrayState::from_snapshot(&core.snapshot()).expression,
            PetExpression::Wink
        );
    }

    #[test]
    fn tray_manual_hide_and_niri_compositor_hide_combine_as_effective_visible_invariant() {
        use std::collections::{BTreeMap, BTreeSet};

        let mut core = sample_core_with_extra();
        core.settings.yield_on_fullscreen = true;
        let _ = core.on_wayland_event(WaylandEvent::OutputsChanged {
            outputs: vec![ConnectedOutput {
                name: "eDP-1".to_string(),
                description: Some("Internal".to_string()),
                logical_width: 1440,
                logical_height: 900,
                scale: 2.0,
            }],
            active_output: Some("eDP-1".to_string()),
        });

        let room = VisitRoomInfo {
            room_id: "room-vis-invariant".to_string(),
            role: VisitRoomRole::Host,
            mode: VisitHubMode::Desk,
            peer: VisitPeerProfile {
                uid: "KC-9P4Q2W8".to_string(),
                nick: "糯米".to_string(),
                breed: "ragdoll".to_string(),
            },
            matched: false,
            anonymous: false,
            free_chat_unlocked: true,
            match_vibe: "any".to_string(),
            auto_start_vibe: None,
            suggested_vibe: None,
            suggested_by: None,
        };
        let _ = core.on_visit_event(VisitEvent::RoomJoined {
            room,
            peer_appearance: None,
        });

        let has_update_scene = |fx: &[DaemonEffect]| {
            fx.iter().any(|e| {
                matches!(
                    e,
                    DaemonEffect::Shell(cmd) if matches!(cmd.as_ref(), ShellCommand::UpdateScene { .. })
                )
            })
        };
        let has_set_visible = |fx: &[DaemonEffect], surface: SurfaceId, visible: bool| {
            fx.contains(&DaemonEffect::shell(ShellCommand::SetSurfaceVisible {
                surface,
                visible,
            }))
        };

        assert!(core.pet_visible);
        assert!(!core.is_compositor_hidden());
        assert!(core.effective_visible());
        assert!(core.recommended_frame_interval().is_some());

        // Scenario 1: User hides pet from tray first; opening & closing Niri Overview/fullscreen MUST NOT unhide it!
        let tray_hide_fx = core.on_tray_action(TrayAction::TogglePetVisible);
        assert!(!core.pet_visible);
        assert!(!core.is_compositor_hidden());
        assert!(!core.effective_visible());
        assert_eq!(core.recommended_frame_interval(), None);
        assert!(core.on_tick(0.033).is_empty());
        assert!(has_set_visible(&tray_hide_fx, SurfaceId::Main, false));
        assert!(has_set_visible(&tray_hide_fx, SurfaceId::VisitGuest, false));

        // Mutations while !effective_visible must skip render updates (UpdateScene)
        let hidden_key_fx = core.on_input_event(GlobalInputEvent::KeyDown {
            key_id: "a".to_string(),
            is_left_hand: true,
        });
        assert!(!has_update_scene(&hidden_key_fx));
        let hidden_breed_fx = core.on_panel_command(PanelCommand::SetBreed {
            breed: "calico".to_string(),
        });
        assert!(!has_update_scene(&hidden_breed_fx));
        let hidden_vkey_fx = core.on_visit_event(VisitEvent::RemoteKeyPulse { zone: 1 });
        assert!(!has_update_scene(&hidden_vkey_fx));

        // Niri Overview opens while already manually hidden
        let niri_open_fx = core.on_compositor_event(CompositorAwarenessState {
            available: true,
            overview_open: true,
            fullscreen_outputs: BTreeSet::from(["eDP-1".to_string()]),
            focused_app_id: Some("mpv".to_string()),
            active_output_app_ids: BTreeMap::new(),
        });
        assert!(!core.pet_visible);
        assert!(core.is_compositor_hidden());
        assert!(!core.effective_visible());
        assert_eq!(core.recommended_frame_interval(), None);
        assert!(!has_set_visible(&niri_open_fx, SurfaceId::Main, true));

        // Niri Overview & fullscreen close -> MUST NOT accidentally unhide manually-hidden pet!
        let niri_close_fx = core.on_compositor_event(CompositorAwarenessState {
            available: true,
            overview_open: false,
            fullscreen_outputs: BTreeSet::new(),
            focused_app_id: Some("foot".to_string()),
            active_output_app_ids: BTreeMap::new(),
        });
        assert!(!core.pet_visible);
        assert!(!core.is_compositor_hidden());
        assert!(!core.effective_visible());
        assert_eq!(core.recommended_frame_interval(), None);
        assert!(core.on_tick(0.033).is_empty());
        assert!(
            !has_set_visible(&niri_close_fx, SurfaceId::Main, true),
            "closing Niri Overview/fullscreen must never unhide a tray-hidden pet"
        );
        assert!(!has_set_visible(
            &niri_close_fx,
            SurfaceId::VisitGuest,
            true
        ));
        assert!(!has_update_scene(&niri_close_fx));

        // User unhides from tray -> now both user_pet_visible && !compositor_hidden are true, so it unhides!
        let tray_show_fx = core.on_tray_action(TrayAction::TogglePetVisible);
        assert!(core.pet_visible);
        assert!(!core.is_compositor_hidden());
        assert!(core.effective_visible());
        assert!(has_set_visible(&tray_show_fx, SurfaceId::Main, true));
        assert!(has_set_visible(&tray_show_fx, SurfaceId::VisitGuest, true));
        assert!(has_update_scene(&tray_show_fx));
        assert!(core.recommended_frame_interval().is_some());
        assert!(!core.on_tick(0.033).is_empty());

        // Scenario 2: Niri hides pet first; tray Show/Hide while Niri is hiding must wait for BOTH conditions!
        let niri_hide_fx = core.on_compositor_event(CompositorAwarenessState {
            available: true,
            overview_open: true,
            fullscreen_outputs: BTreeSet::new(),
            focused_app_id: None,
            active_output_app_ids: BTreeMap::new(),
        });
        assert!(core.pet_visible);
        assert!(core.snapshot().pet_visible);
        assert!(core.is_compositor_hidden());
        assert!(!core.effective_visible());
        assert_eq!(core.recommended_frame_interval(), None);
        assert!(core.on_tick(0.033).is_empty());
        assert!(has_set_visible(&niri_hide_fx, SurfaceId::Main, false));
        assert!(has_set_visible(&niri_hide_fx, SurfaceId::VisitGuest, false));

        // User hides pet via tray while Niri Overview is open -> user_pet_visible becomes false
        let tray_hide_during_niri = core.on_tray_action(TrayAction::TogglePetVisible);
        assert!(!core.pet_visible);
        assert!(!core.snapshot().pet_visible);
        assert!(core.is_compositor_hidden());
        assert!(!core.effective_visible());
        assert!(!has_set_visible(
            &tray_hide_during_niri,
            SurfaceId::Main,
            true
        ));

        // User clicks Show Pet in tray while Niri Overview is STILL open -> user_pet_visible=true,
        // but compositor_hidden is still true so it MUST NOT unhide yet!
        let tray_show_during_niri = core.on_tray_action(TrayAction::TogglePetVisible);
        assert!(core.pet_visible);
        assert!(core.snapshot().pet_visible);
        assert!(core.is_compositor_hidden());
        assert!(!core.effective_visible());
        assert_eq!(core.recommended_frame_interval(), None);
        assert!(core.on_tick(0.033).is_empty());
        assert!(
            !has_set_visible(&tray_show_during_niri, SurfaceId::Main, true),
            "must not unhide while compositor_hidden is still true"
        );
        assert!(!has_update_scene(&tray_show_during_niri));

        // Now Niri Overview closes while user_pet_visible == true -> unhides cleanly!
        let niri_unhide_fx = core.on_compositor_event(CompositorAwarenessState {
            available: true,
            overview_open: false,
            fullscreen_outputs: BTreeSet::new(),
            focused_app_id: Some("foot".to_string()),
            active_output_app_ids: BTreeMap::new(),
        });
        assert!(core.pet_visible);
        assert!(!core.is_compositor_hidden());
        assert!(core.effective_visible());
        assert!(has_set_visible(&niri_unhide_fx, SurfaceId::Main, true));
        assert!(has_set_visible(
            &niri_unhide_fx,
            SurfaceId::VisitGuest,
            true
        ));
        assert!(has_update_scene(&niri_unhide_fx));
        assert!(core.recommended_frame_interval().is_some());
        assert!(!core.on_tick(0.033).is_empty());
    }

    #[test]
    fn inbound_remote_pet_head_and_chin_trigger_matching_reactions_instead_of_nose_boop() {
        use kurocat_core::ClickTarget;

        let mut core = sample_core_with_extra();
        let _ = core.on_visit_event(VisitEvent::RemotePet {
            kind: VisitPetKind::Head,
        });
        assert_eq!(core.pet.last_click_target, Some(ClickTarget::Head));
        let _ = core.on_tick(0.08);
        assert!(core.pet.pose().head_pet_amount > 0.6);
        assert_eq!(core.pet.pose().boop_sneeze_amount, 0.0);

        let mut core_chin = sample_core_with_extra();
        let _ = core_chin.on_visit_event(VisitEvent::RemotePet {
            kind: VisitPetKind::Chin,
        });
        assert_eq!(core_chin.pet.last_click_target, Some(ClickTarget::Chin));
        let _ = core_chin.on_tick(0.08);
        assert!(core_chin.pet.pose().chin_scratch_amount > 0.6);
        assert_eq!(core_chin.pet.pose().boop_sneeze_amount, 0.0);
    }

    #[test]
    fn sleep_4hz_dt_clamp_runs_at_realtime_and_deep_sleep_static_purrs_without_rendering() {
        assert!(
            (compute_tick_dt_secs(Duration::from_millis(250), FpsPacingTier::Sleep) - 0.25).abs()
                < 1e-5
        );
        assert!(
            (compute_tick_dt_secs(Duration::from_millis(800), FpsPacingTier::Active)
                - MAX_MAIN_LOOP_DT_SECS)
                .abs()
                < 1e-5
        );
        assert!(
            (compute_tick_dt_secs(Duration::from_secs(2), FpsPacingTier::DeepSleepStatic) - 2.0)
                .abs()
                < 1e-5
        );

        let mut core = sample_core_with_extra();
        let _ = core.on_panel_command(PanelCommand::SetSoundConfig {
            sound_enabled: true,
            typing_sound_enabled: true,
            idle_purr_enabled: true,
            sound_muted: false,
            sound_volume: 0.8,
        });

        // Stepping at 4 Hz Sleep cadence (0.25s) reaches DeepSleepStatic at ~80s (328 steps = 82s), NOT 0.4x slow-mo!
        for _ in 0..328 {
            let dt = compute_tick_dt_secs(Duration::from_millis(250), core.pacing_tier());
            let _ = core.on_tick(dt);
        }
        assert_eq!(core.pacing_tier(), FpsPacingTier::DeepSleepStatic);
        assert_eq!(core.recommended_frame_interval(), None);

        // In DeepSleepStatic, periodic dozing purr still triggers cleanly every ~6.5s with ZERO UpdateScene renders!
        let mut purr_count = 0_usize;
        for _ in 0..10 {
            let dt = compute_tick_dt_secs(Duration::from_secs(2), core.pacing_tier());
            let fx = core.on_tick(dt);
            assert!(
                !fx.iter().any(|e| matches!(
                    e,
                    DaemonEffect::Shell(cmd) if matches!(cmd.as_ref(), ShellCommand::UpdateScene { .. })
                )),
                "DeepSleepStatic dozing purr must never wake 30Hz rendering or emit UpdateScene, got {fx:?}"
            );
            assert_eq!(core.pacing_tier(), FpsPacingTier::DeepSleepStatic);
            if fx.contains(&DaemonEffect::PlaySound(SoundCue::Purr)) {
                purr_count += 1;
            }
        }
        assert!(
            (2..=4).contains(&purr_count),
            "expected ~3 periodic purrs across 20s of DeepSleepStatic, got {purr_count}"
        );

        // Muting or hiding immediately stops DeepSleepStatic purring
        let _ = core.on_panel_command(PanelCommand::SetSoundConfig {
            sound_enabled: true,
            typing_sound_enabled: true,
            idle_purr_enabled: true,
            sound_muted: true,
            sound_volume: 0.8,
        });
        for _ in 0..5 {
            assert!(core.on_tick(2.0).is_empty());
        }
    }

    #[test]
    fn daemon_shell_loop_always_invokes_shutdown_before_surface_drop_on_every_exit_reason() {
        use kurocat_render::{PetRenderer, PresentSurfaceId, RenderSurface, RenderedFrame};
        use std::cell::RefCell;
        use std::rc::Rc;

        struct RecordingRenderer {
            log: Rc<RefCell<Vec<String>>>,
        }

        impl PetRenderer for RecordingRenderer {
            fn render_frame(
                &mut self,
                scene: &RenderScene,
                physical_w: u32,
                physical_h: u32,
                scale: f32,
            ) -> RenderedFrame {
                let (lw, lh) =
                    kurocat_render::logical_size_from_physical(physical_w, physical_h, scale);
                RenderedFrame {
                    surface: RenderSurface::new(physical_w, physical_h),
                    logical_width: lw,
                    logical_height: lh,
                    scale,
                    hit_mask: self.hit_mask(scene, lw, lh),
                }
            }

            fn release_surface(&mut self, surface_id: PresentSurfaceId) {
                self.log
                    .borrow_mut()
                    .push(format!("release_surface:{}", surface_id.0));
            }
        }

        impl Drop for RecordingRenderer {
            fn drop(&mut self) {
                self.log
                    .borrow_mut()
                    .push("drop_renderer_egl_terminate".to_string());
            }
        }

        struct FakeMappedWlSurface {
            id: PresentSurfaceId,
            log: Rc<RefCell<Vec<String>>>,
        }

        impl Drop for FakeMappedWlSurface {
            fn drop(&mut self) {
                self.log
                    .borrow_mut()
                    .push(format!("drop_wl_surface:{}", self.id.0));
            }
        }

        struct FakeShell {
            mapped: Option<FakeMappedWlSurface>,
            log: Rc<RefCell<Vec<String>>>,
            exit_flag: bool,
            fail_on_iter: bool,
        }

        impl Drop for FakeShell {
            fn drop(&mut self) {
                self.log
                    .borrow_mut()
                    .push("drop_shell_wl_display".to_string());
            }
        }

        impl DaemonShellDriver<RecordingRenderer> for FakeShell {
            fn should_exit(&self) -> bool {
                self.exit_flag
            }

            fn step(
                &mut self,
                _renderer: &mut RecordingRenderer,
                timeout: Option<Duration>,
            ) -> Result<Vec<WaylandEvent>, WaylandError> {
                if timeout != Some(Duration::ZERO) && self.fail_on_iter {
                    return Err(WaylandError::InsertWaylandSource(
                        "compositor disconnected".to_string(),
                    ));
                }
                Ok(Vec::new())
            }

            fn release_all_surfaces(&mut self, renderer: &mut RecordingRenderer) {
                if let Some(surf) = self.mapped.as_ref() {
                    renderer.release_surface(surf.id);
                }
            }

            fn shutdown(&mut self, renderer: &mut RecordingRenderer) {
                if let Some(surf) = self.mapped.take() {
                    renderer.release_surface(surf.id);
                    drop(surf);
                }
            }
        }

        // 1. SIGINT / SIGTERM / TrayAction::Quit / PanelCommand::QuitDaemon (`shutdown_requested = true`)
        //    `shell` is declared BEFORE `renderer` and `drop(renderer)` runs before `shell` drops.
        let log1 = Rc::new(RefCell::new(Vec::new()));
        {
            let mut shell1 = FakeShell {
                mapped: Some(FakeMappedWlSurface {
                    id: PresentSurfaceId(11),
                    log: Rc::clone(&log1),
                }),
                log: Rc::clone(&log1),
                exit_flag: false,
                fail_on_iter: false,
            };
            let mut renderer1 = RecordingRenderer {
                log: Rc::clone(&log1),
            };
            let shutdown_flag1 = AtomicBool::new(false);
            run_shell_loop_with_teardown(
                &mut shell1,
                &mut renderer1,
                &shutdown_flag1,
                |_s, _r, _events, is_initial| {
                    if !is_initial {
                        shutdown_flag1.store(true, Ordering::SeqCst);
                    }
                    Some(Duration::from_millis(33))
                },
            )
            .expect("clean quit exit");
            drop(renderer1);
        }
        assert_eq!(
            *log1.borrow(),
            vec![
                "release_surface:11".to_string(),
                "drop_wl_surface:11".to_string(),
                "drop_renderer_egl_terminate".to_string(),
                "drop_shell_wl_display".to_string(),
            ]
        );

        // 2. Compositor disconnect error during step -> STILL runs shutdown and drops renderer before wl_display!
        let log2 = Rc::new(RefCell::new(Vec::new()));
        {
            let mut shell2 = FakeShell {
                mapped: Some(FakeMappedWlSurface {
                    id: PresentSurfaceId(22),
                    log: Rc::clone(&log2),
                }),
                log: Rc::clone(&log2),
                exit_flag: false,
                fail_on_iter: true,
            };
            let mut renderer2 = RecordingRenderer {
                log: Rc::clone(&log2),
            };
            let shutdown_flag2 = AtomicBool::new(false);
            let res2 = run_shell_loop_with_teardown(
                &mut shell2,
                &mut renderer2,
                &shutdown_flag2,
                |_s, _r, _events, _is_initial| Some(Duration::from_millis(33)),
            );
            assert!(res2.is_err());
            drop(renderer2);
        }
        assert_eq!(
            *log2.borrow(),
            vec![
                "release_surface:22".to_string(),
                "drop_wl_surface:22".to_string(),
                "drop_renderer_egl_terminate".to_string(),
                "drop_shell_wl_display".to_string(),
            ]
        );

        // 3. Early return (`?`) or panic unwind after `shell` + `renderer` initialization:
        //    reverse declaration order (`shell` declared before `renderer`) guarantees `renderer`
        //    (`eglTerminate`) drops strictly BEFORE `shell` (`wl_display`)!
        let log3 = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        struct UnwindGuard(&'static str, std::sync::Arc<std::sync::Mutex<Vec<String>>>);
        impl Drop for UnwindGuard {
            fn drop(&mut self) {
                self.1.lock().unwrap().push(self.0.to_string());
            }
        }
        let log3_clone = std::sync::Arc::clone(&log3);
        let unwind_res = std::panic::catch_unwind(move || {
            let _shell = UnwindGuard("drop_shell_wl_display", std::sync::Arc::clone(&log3_clone));
            let _renderer = UnwindGuard(
                "drop_renderer_egl_terminate",
                std::sync::Arc::clone(&log3_clone),
            );
            panic!("simulated post-init unwind");
        });
        assert!(unwind_res.is_err());
        assert_eq!(
            *log3.lock().unwrap(),
            vec![
                "drop_renderer_egl_terminate".to_string(),
                "drop_shell_wl_display".to_string(),
            ]
        );
    }

    #[test]
    fn daemon_syncs_keyboard_orientation_tail_key_mode_and_ids_and_refreshes_on_mouse_move() {
        use kurocat_core::{KeyboardOrientation, TailKeyMode};

        let mut boot_settings = ProfileSettings {
            cat_breed: "calico".to_string(),
            keyboard_orientation: "viewer".to_string(),
            ..Default::default()
        };
        boot_settings.set_tail_key_mode(TailKeyMode::Custom);
        boot_settings.set_tail_key_ids(vec!["tab".to_string(), "caps".to_string()]);

        let mut core = DaemonCore::new(
            boot_settings,
            "KC-7K9M3P2".to_string(),
            InputAccessStatus::Active {
                keyboards: 1,
                pointers: 1,
            },
        );
        assert_eq!(core.pet.keyboard_orientation, KeyboardOrientation::Viewer);
        assert_eq!(core.pet.tail_key_mode, TailKeyMode::Custom);
        assert_eq!(core.pet.tail_key_ids, vec!["tab", "caps"]);
        match core.build_main_scene() {
            RenderScene::Main(scene) => {
                assert_eq!(scene.keyboard_orientation, KeyboardOrientation::Viewer);
                assert_eq!(scene.pet.keyboard_orientation, KeyboardOrientation::Viewer);
            }
            other => panic!("expected Main scene, got {other:?}"),
        }

        // Dedicated SetKeyboardOrientation & SetTailKeyMode commands update settings, PetState, and MainPetScene
        let orient_fx = core.on_panel_command(PanelCommand::SetKeyboardOrientation {
            orientation: KeyboardOrientation::Cat,
        });
        assert_eq!(core.settings.keyboard_orientation, "cat");
        assert_eq!(core.pet.keyboard_orientation, KeyboardOrientation::Cat);
        assert!(orient_fx.contains(&DaemonEffect::SaveSettings));
        assert!(orient_fx.contains(&DaemonEffect::BroadcastSnapshot));
        assert!(orient_fx.iter().any(|fx| matches!(
            fx,
            DaemonEffect::Shell(cmd) if matches!(
                cmd.as_ref(),
                ShellCommand::UpdateScene {
                    surface: SurfaceId::Main,
                    scene,
                } if matches!(
                    scene.as_ref(),
                    RenderScene::Main(ms) if ms.keyboard_orientation == KeyboardOrientation::Cat
                )
            )
        )));

        let tail_fx = core.on_panel_command(PanelCommand::SetTailKeyMode {
            mode: TailKeyMode::Edge,
        });
        assert_eq!(core.settings.tail_key_mode(), TailKeyMode::Edge);
        assert_eq!(core.pet.tail_key_mode, TailKeyMode::Edge);
        assert_eq!(
            core.settings.tail_key_ids(),
            vec!["tab", "caps"],
            "changing tailKeyMode must preserve custom tailKeyIds losslessly"
        );
        assert!(tail_fx.contains(&DaemonEffect::SaveSettings));
        assert!(tail_fx.contains(&DaemonEffect::BroadcastSnapshot));

        // UpdateSettings also syncs keyboardOrientation, tailKeyMode, and tailKeyIds live
        let mut updated = core.settings.clone();
        updated.set_keyboard_orientation_mode(KeyboardOrientation::Viewer);
        updated.set_tail_key_mode(TailKeyMode::Off);
        updated.set_tail_key_ids(vec!["enter".to_string(), "space".to_string()]);
        let _ = core.on_panel_command(PanelCommand::UpdateSettings {
            settings: Box::new(updated),
        });
        assert_eq!(core.pet.keyboard_orientation, KeyboardOrientation::Viewer);
        assert_eq!(core.pet.tail_key_mode, TailKeyMode::Off);
        assert_eq!(core.pet.tail_key_ids, vec!["enter", "space"]);

        // Settle into DeepSleepStatic, then verify even a 1px MouseMove wakes pacing to Active,
        // updates cursor_target, and emits UpdateScene when effective_visible() is true!
        for _ in 0..950 {
            let _ = core.on_tick(0.1);
        }
        assert_eq!(core.pacing_tier(), FpsPacingTier::DeepSleepStatic);

        let move_fx = core.on_input_event(GlobalInputEvent::MouseMove { dx: -2.0, dy: 1.0 });
        assert_eq!(core.pacing_tier(), FpsPacingTier::Active);
        assert!(core.pet.cursor_target[0] < 0.5);
        assert!(move_fx.iter().any(|fx| matches!(
            fx,
            DaemonEffect::Shell(cmd) if matches!(
                cmd.as_ref(),
                ShellCommand::UpdateScene { surface: SurfaceId::Main, .. }
            )
        )));

        // Subsequent tick drives responsive mouse paw reach and mouse-follow body lean
        for _ in 0..8 {
            let _ = core.on_tick(1.0 / 30.0);
        }
        assert!(core.pet.pose().mouse_paw_reach > 0.80);

        // While hidden (0 FPS), MouseMove emits zero UpdateScene effects
        let _ = core.on_panel_command(PanelCommand::SetPetVisible { visible: false });
        let hidden_move_fx =
            core.on_input_event(GlobalInputEvent::MouseMove { dx: -30.0, dy: 0.0 });
        assert!(
            hidden_move_fx.is_empty(),
            "hidden pet must emit zero UpdateScene effects on MouseMove"
        );
    }

    #[test]
    fn live_render_mode_switch_releases_surfaces_strictly_before_backend_swap_and_syncs_fallback_notice(
    ) {
        use kurocat_render::{PresentError, PresentGeometry, PresentSurfaceId, SurfacePresenter};

        let mut core = DaemonCore::new(
            ProfileSettings::default(),
            "KC-7K9M3P2".to_string(),
            InputAccessStatus::Active {
                keyboards: 1,
                pointers: 1,
            },
        );
        assert_eq!(core.settings.render_mode_enum(), RenderMode::TwoD);
        assert_eq!(core.snapshot().active_render_mode, RenderMode::TwoD);
        assert_eq!(core.snapshot().render_fallback_notice, None);

        // 1. PanelCommand::SetRenderMode(ThreeD) updates settings and emits SetRenderMode + SaveSettings + BroadcastSnapshot
        let fx_3d = core.on_panel_command(PanelCommand::SetRenderMode {
            mode: RenderMode::ThreeD,
        });
        assert_eq!(core.settings.render_mode, "3d");
        assert!(fx_3d.contains(&DaemonEffect::SetRenderMode(RenderMode::ThreeD)));
        assert!(fx_3d.contains(&DaemonEffect::SaveSettings));
        assert!(fx_3d.contains(&DaemonEffect::BroadcastSnapshot));

        struct SwitchOrderingShell {
            surface_ids: Vec<PresentSurfaceId>,
            observed_release_modes: Vec<(PresentSurfaceId, RenderMode)>,
        }

        impl DaemonShellDriver<HybridPetRenderer> for SwitchOrderingShell {
            fn should_exit(&self) -> bool {
                true
            }

            fn step(
                &mut self,
                _renderer: &mut HybridPetRenderer,
                _timeout: Option<Duration>,
            ) -> Result<Vec<WaylandEvent>, WaylandError> {
                Ok(Vec::new())
            }

            fn release_all_surfaces(&mut self, renderer: &mut HybridPetRenderer) {
                for &id in &self.surface_ids {
                    // Record which mode `renderer` was STILL in at the exact moment `release_surface` ran!
                    self.observed_release_modes
                        .push((id, renderer.desired_mode()));
                    renderer.release_surface(id);
                }
            }

            fn shutdown(&mut self, renderer: &mut HybridPetRenderer) {
                self.release_all_surfaces(renderer);
            }
        }

        let mut shell = SwitchOrderingShell {
            surface_ids: vec![PresentSurfaceId(1), PresentSurfaceId(2)],
            observed_release_modes: Vec::new(),
        };
        let mut renderer = HybridPetRenderer::new(RenderMode::TwoD);

        // 2. apply_render_mode_switch releases all surfaces while renderer is STILL in TwoD, THEN flips to ThreeD
        let switched_fx =
            apply_render_mode_switch(&mut shell, &mut renderer, &mut core, RenderMode::ThreeD);
        assert_eq!(
            shell.observed_release_modes,
            vec![
                (PresentSurfaceId(1), RenderMode::TwoD),
                (PresentSurfaceId(2), RenderMode::TwoD),
            ],
            "shell.release_all_surfaces must run strictly BEFORE renderer.set_desired_mode(ThreeD)"
        );
        assert_eq!(renderer.desired_mode(), RenderMode::ThreeD);

        // 3. Simulate lazy 3D init failing on first frame -> renderer falls back silently to 2D
        struct ShmOnlyPresenter;
        impl SurfacePresenter for ShmOnlyPresenter {
            fn present_shm_argb8888(
                &mut self,
                _physical_w: u32,
                _physical_h: u32,
                fill_argb_le: &mut dyn FnMut(&mut [u8]),
            ) -> Result<(), PresentError> {
                let mut buf = [0_u8; 16];
                fill_argb_le(&mut buf);
                Ok(())
            }
        }

        let scene = core.build_main_scene();
        renderer
            .present_frame(
                &scene,
                PresentGeometry::from_physical(PresentSurfaceId(1), 2, 2, 1.0),
                &mut ShmOnlyPresenter,
            )
            .expect("silent 2D fallback present");
        assert_eq!(renderer.active_mode(), RenderMode::TwoD);
        assert!(renderer.fallback_notice().is_some());

        let sync_fx = core.sync_renderer_state(
            renderer.active_mode(),
            renderer.fallback_notice().map(ToString::to_string),
        );
        assert!(
            switched_fx.contains(&DaemonEffect::BroadcastSnapshot)
                || sync_fx == vec![DaemonEffect::BroadcastSnapshot],
            "fallback notice must trigger BroadcastSnapshot on either immediate or lazy 2D fallback"
        );
        let snap = core.snapshot();
        assert_eq!(snap.active_render_mode, RenderMode::TwoD);
        assert!(snap
            .render_fallback_notice
            .as_deref()
            .is_some_and(|n| !n.is_empty()));

        // 4. Switching back to TwoD releases surfaces BEFORE flipping desired_mode to TwoD and clears fallback notice
        shell.observed_release_modes.clear();
        let _ = core.on_panel_command(PanelCommand::SetRenderMode {
            mode: RenderMode::TwoD,
        });
        let _ = apply_render_mode_switch(&mut shell, &mut renderer, &mut core, RenderMode::TwoD);
        assert_eq!(
            shell.observed_release_modes,
            vec![
                (PresentSurfaceId(1), RenderMode::ThreeD),
                (PresentSurfaceId(2), RenderMode::ThreeD),
            ],
            "shell.release_all_surfaces must run strictly BEFORE renderer.set_desired_mode(TwoD)"
        );
        assert_eq!(core.snapshot().active_render_mode, RenderMode::TwoD);
        assert_eq!(core.snapshot().render_fallback_notice, None);
    }

    #[test]
    fn daemon_core_loads_and_applies_wardrobe_commands_attaches_to_main_scene_and_persists_losslessly(
    ) {
        use kurocat_core::{
            load_wardrobe_state, wardrobe_path_in, WardrobeSlot, WardrobeTransform,
            UNTOUCHED_MINIGAME_FILES,
        };
        use std::fs;
        use tempfile::tempdir;

        let dir = tempdir().expect("temp profile dir");
        let profile_dir = dir.path();

        // Seed untouched mini-game files and an existing settings.json + official wardrobe.json fixture
        for &fname in UNTOUCHED_MINIGAME_FILES {
            fs::write(
                profile_dir.join(fname),
                format!(r#"{{"game":"{fname}","coins":88}}"#),
            )
            .expect("seed minigame file");
        }
        let initial_settings_raw = r#"{"catBreed":"black","renderMode":"3d"}"#;
        fs::write(profile_dir.join("settings.json"), initial_settings_raw)
            .expect("seed settings.json");

        let fixture_json = r##"{
  "plazaBaseUrl": "https://kurocat.org/skins",
  "activeAccessories": {
    "headTop": "sprout",
    "headset": false,
    "customSticker": { "id": "moon-star", "alpha": 0.85 }
  },
  "importedSkins": [{ "id": "skin-nebula", "title": "星云" }],
  "importedAccessories": [],
  "futureUpstreamField": { "preserve": true, "version": 7 }
}"##;
        fs::write(wardrobe_path_in(profile_dir), fixture_json).expect("seed wardrobe.json");

        let loaded_wardrobe = load_wardrobe_state_or_default(profile_dir);
        let mut core = sample_core_with_extra().with_wardrobe(loaded_wardrobe);
        assert_eq!(
            core.snapshot()
                .wardrobe
                .equipped_slot(WardrobeSlot::HeadTop),
            Some("sprout")
        );

        // 1. Equip witch-hat on headTop -> updates MainPetScene, emits SaveWardrobe & BroadcastSnapshot (never SaveSettings)
        let equip_fx = core.on_panel_command(PanelCommand::EquipWardrobeSlot {
            slot: WardrobeSlot::HeadTop,
            item_id: Some("witch-hat".to_string()),
        });
        assert!(equip_fx.contains(&DaemonEffect::SaveWardrobe));
        assert!(equip_fx.contains(&DaemonEffect::BroadcastSnapshot));
        assert!(!equip_fx.contains(&DaemonEffect::SaveSettings));
        let main_scene_matches = equip_fx.iter().find_map(|fx| match fx {
            DaemonEffect::Shell(cmd) => match cmd.as_ref() {
                ShellCommand::UpdateScene {
                    surface: SurfaceId::Main,
                    scene,
                } => match scene.as_ref() {
                    RenderScene::Main(main) => Some(main.wardrobe.clone()),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        });
        assert_eq!(
            main_scene_matches
                .as_ref()
                .and_then(|w| w.equipped_slot(WardrobeSlot::HeadTop)),
            Some("witch-hat")
        );

        // Duplicate equip is a clean no-op
        assert!(core
            .on_panel_command(PanelCommand::EquipWardrobeSlot {
                slot: WardrobeSlot::HeadTop,
                item_id: Some("witch-hat".to_string()),
            })
            .is_empty());

        // 2. Headset toggle, slot color preset, clamped transform, face & neck equip, and slot reset
        let hs_fx = core.on_panel_command(PanelCommand::SetWardrobeHeadset { enabled: true });
        assert!(hs_fx.contains(&DaemonEffect::SaveWardrobe));
        assert!(core.wardrobe.headset_enabled());

        let col_fx = core.on_panel_command(PanelCommand::SetWardrobeSlotColor {
            slot: WardrobeSlot::HeadTop,
            color: "#3D7FD6".to_string(),
            accent: Some("#FFE066".to_string()),
        });
        assert!(col_fx.contains(&DaemonEffect::SaveWardrobe));
        assert_eq!(
            core.wardrobe.slot_color(WardrobeSlot::HeadTop),
            Some("#3d7fd6")
        );
        assert_eq!(
            core.wardrobe.slot_accent(WardrobeSlot::HeadTop),
            Some("#ffe066")
        );

        let tf_fx = core.on_panel_command(PanelCommand::SetWardrobeTransform {
            slot: WardrobeSlot::HeadTop,
            transform: WardrobeTransform {
                x: 4.5,     // clamped -> 1.0
                y: -0.25,   // kept
                scale: 0.1, // clamped -> 0.5
            },
        });
        assert!(tf_fx.contains(&DaemonEffect::SaveWardrobeDebounced));
        assert_eq!(
            core.wardrobe.slot_transform(WardrobeSlot::HeadTop),
            WardrobeTransform::new(1.0, -0.25, 0.5)
        );

        let _ = core.on_panel_command(PanelCommand::EquipWardrobeSlot {
            slot: WardrobeSlot::Face,
            item_id: Some("round-glasses".to_string()),
        });
        let _ = core.on_panel_command(PanelCommand::SetWardrobeTransform {
            slot: WardrobeSlot::Face,
            transform: WardrobeTransform::new(0.1, 0.15, 1.25),
        });
        let reset_fx = core.on_panel_command(PanelCommand::ResetWardrobeSlot {
            slot: WardrobeSlot::Face,
        });
        assert!(reset_fx.contains(&DaemonEffect::SaveWardrobe));
        assert_eq!(
            core.wardrobe.equipped_slot(WardrobeSlot::Face),
            Some("round-glasses"),
            "ResetWardrobeSlot resets overrides while keeping equipped item"
        );
        assert_eq!(
            core.wardrobe.slot_transform(WardrobeSlot::Face),
            WardrobeTransform::default()
        );

        // 3. While pet is hidden, Wardrobe commands still persist & broadcast without emitting UpdateScene
        let _ = core.on_panel_command(PanelCommand::SetPetVisible { visible: false });
        let hidden_fx = core.on_panel_command(PanelCommand::EquipWardrobeSlot {
            slot: WardrobeSlot::Neck,
            item_id: Some("red-bowtie".to_string()),
        });
        assert_eq!(
            hidden_fx,
            vec![DaemonEffect::SaveWardrobe, DaemonEffect::BroadcastSnapshot]
        );
        let _ = core.on_panel_command(PanelCommand::SetPetVisible { visible: true });

        // Verify build_main_scene carries full updated WardrobeState
        match core.build_main_scene() {
            RenderScene::Main(main) => {
                assert_eq!(main.wardrobe, core.wardrobe);
                assert_eq!(
                    main.wardrobe.equipped_slot(WardrobeSlot::Neck),
                    Some("red-bowtie")
                );
            }
            other => panic!("expected RenderScene::Main, got {other:?}"),
        }

        // 4. Persist via persist_wardrobe_safely -> round-trip preserves unknown fields & never touches settings.json or mini-games
        persist_wardrobe_safely(profile_dir, &core.wardrobe);
        let reloaded = load_wardrobe_state(profile_dir).expect("reload saved wardrobe.json");
        assert_eq!(reloaded, core.wardrobe);
        assert_eq!(
            reloaded.extra.get("futureUpstreamField"),
            Some(&json!({ "preserve": true, "version": 7 }))
        );
        assert_eq!(
            reloaded.active_accessories.extra.get("customSticker"),
            Some(&json!({ "id": "moon-star", "alpha": 0.85 }))
        );
        assert_eq!(
            fs::read_to_string(profile_dir.join("settings.json")).expect("settings.json intact"),
            initial_settings_raw
        );
        for &fname in UNTOUCHED_MINIGAME_FILES {
            assert_eq!(
                fs::read_to_string(profile_dir.join(fname)).expect("minigame intact"),
                format!(r#"{{"game":"{fname}","coins":88}}"#)
            );
        }
    }

    #[test]
    fn daemon_core_imports_valid_local_glb_rejects_invalid_files_and_removes_sidecars_cleanly() {
        use kurocat_core::wardrobe::{
            accessory_sidecar_path_in, load_accessory_sidecar, load_wardrobe_state, WardrobeSlot,
            UNTOUCHED_MINIGAME_FILES,
        };
        use std::fs;

        let dir = tempfile::tempdir().expect("temp profile dir");
        let profile_dir = dir.path();

        for &fname in UNTOUCHED_MINIGAME_FILES {
            fs::write(
                profile_dir.join(fname),
                format!(r#"{{"game":"{fname}","untouched":true}}"#),
            )
            .unwrap();
        }

        let mut core = sample_core_with_extra().with_profile_dir(profile_dir);
        let _ = core.on_panel_command(PanelCommand::EquipWardrobeSlot {
            slot: WardrobeSlot::Face,
            item_id: Some("pixel-shades".to_string()),
        });

        // 1. Missing file -> non-fatal wardrobe_notice + BroadcastSnapshot, existing loadout preserved
        let missing_fx = core.on_panel_command(PanelCommand::ImportWardrobeGlb {
            path: profile_dir
                .join("does_not_exist.glb")
                .to_string_lossy()
                .into_owned(),
            slot: WardrobeSlot::HeadTop,
            name: None,
        });
        assert_eq!(missing_fx, vec![DaemonEffect::BroadcastSnapshot]);
        assert!(core
            .snapshot()
            .wardrobe_notice
            .as_deref()
            .is_some_and(|n| n.contains("导入失败")));
        assert_eq!(core.wardrobe.equipped_slot(WardrobeSlot::HeadTop), None);
        assert_eq!(
            core.wardrobe.equipped_slot(WardrobeSlot::Face),
            Some("pixel-shades")
        );

        // 2. Bad magic bytes -> non-fatal wardrobe_notice
        let bad_magic_path = profile_dir.join("bad_magic.glb");
        fs::write(&bad_magic_path, b"NOT_GLTF_1234567890123456").unwrap();
        let bad_fx = core.on_panel_command(PanelCommand::ImportWardrobeGlb {
            path: bad_magic_path.to_string_lossy().into_owned(),
            slot: WardrobeSlot::HeadTop,
            name: None,
        });
        assert_eq!(bad_fx, vec![DaemonEffect::BroadcastSnapshot]);
        assert!(core
            .snapshot()
            .wardrobe_notice
            .as_deref()
            .is_some_and(|n| n.contains("glTF")));

        // 3. Construct a valid rigid triangle `.glb` on disk and import via `file://` URI
        let tri_positions: [[f32; 3]; 3] = [[-0.4, 0.0, 0.0], [0.4, 0.0, 0.0], [0.0, 0.7, 0.1]];
        let mut tri_bin = Vec::with_capacity(36);
        for p in tri_positions {
            for f in p {
                tri_bin.extend_from_slice(&f.to_le_bytes());
            }
        }
        let mut tri_json = serde_json::to_vec(&json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [{ "nodes": [0] }],
            "nodes": [{ "mesh": 0 }],
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 } }] }],
            "buffers": [{ "byteLength": tri_bin.len() }],
            "bufferViews": [{ "buffer": 0, "byteOffset": 0, "byteLength": tri_bin.len() }],
            "accessors": [{
                "bufferView": 0,
                "componentType": 5126,
                "count": 3,
                "type": "VEC3",
                "min": [-0.4, 0.0, 0.0],
                "max": [0.4, 0.7, 0.1]
            }]
        }))
        .unwrap();
        while !tri_json.len().is_multiple_of(4) {
            tri_json.push(b' ');
        }
        let total_len = (12 + 8 + tri_json.len() + 8 + tri_bin.len()) as u32;
        let mut valid_glb = Vec::with_capacity(total_len as usize);
        valid_glb.extend_from_slice(b"glTF");
        valid_glb.extend_from_slice(&2_u32.to_le_bytes());
        valid_glb.extend_from_slice(&total_len.to_le_bytes());
        valid_glb.extend_from_slice(&(tri_json.len() as u32).to_le_bytes());
        valid_glb.extend_from_slice(b"JSON");
        valid_glb.extend_from_slice(&tri_json);
        valid_glb.extend_from_slice(&(tri_bin.len() as u32).to_le_bytes());
        valid_glb.extend_from_slice(b"BIN\0");
        valid_glb.extend_from_slice(&tri_bin);

        let glb_file = profile_dir.join("star_crown.glb");
        fs::write(&glb_file, &valid_glb).unwrap();

        let ok_fx = core.on_panel_command(PanelCommand::ImportWardrobeGlb {
            path: format!("file://{}", glb_file.display()),
            slot: WardrobeSlot::HeadTop,
            name: Some("星光皇冠".to_string()),
        });
        assert!(ok_fx.contains(&DaemonEffect::SaveWardrobe));
        assert!(ok_fx.contains(&DaemonEffect::BroadcastSnapshot));
        assert_eq!(core.wardrobe.imported_accessories.len(), 1);

        let imported = core.wardrobe.imported_accessories[0].clone();
        assert_eq!(imported.name, "星光皇冠");
        assert_eq!(
            core.wardrobe.equipped_slot(WardrobeSlot::HeadTop),
            Some(imported.accessory_id.as_str())
        );
        // Existing face slot untouched!
        assert_eq!(
            core.wardrobe.equipped_slot(WardrobeSlot::Face),
            Some("pixel-shades")
        );

        // Verify MainPetScene carries `profile_dir` + updated `wardrobe`
        match core.build_main_scene() {
            RenderScene::Main(main) => {
                assert_eq!(main.profile_dir.as_deref(), Some(profile_dir));
                assert_eq!(
                    main.wardrobe.equipped_slot(WardrobeSlot::HeadTop),
                    Some(imported.accessory_id.as_str())
                );
            }
            other => panic!("expected RenderScene::Main, got {other:?}"),
        }

        // Verify sidecar and wardrobe.json on disk
        let sidecar =
            load_accessory_sidecar(profile_dir, &imported.accessory_id).expect("sidecar written");
        assert_eq!(sidecar.glb_bytes, valid_glb);
        let disk_ws = load_wardrobe_state(profile_dir).expect("wardrobe.json written");
        assert_eq!(disk_ws, core.wardrobe);

        // 4. RemoveWardrobeAccessory unequips slot, deletes sidecar file, and leaves mini-games untouched
        let sidecar_path = accessory_sidecar_path_in(profile_dir, &imported.accessory_id).unwrap();
        assert!(sidecar_path.exists());
        let rm_fx = core.on_panel_command(PanelCommand::RemoveWardrobeAccessory {
            item_id: imported.id,
        });
        assert!(rm_fx.contains(&DaemonEffect::SaveWardrobe));
        assert!(rm_fx.contains(&DaemonEffect::BroadcastSnapshot));
        assert_eq!(core.wardrobe.equipped_slot(WardrobeSlot::HeadTop), None);
        assert!(core.wardrobe.imported_accessories.is_empty());
        assert!(!sidecar_path.exists());

        for &fname in UNTOUCHED_MINIGAME_FILES {
            assert_eq!(
                fs::read_to_string(profile_dir.join(fname)).unwrap(),
                format!(r#"{{"game":"{fname}","untouched":true}}"#)
            );
        }

        // 5. ImportWardrobeSticker validates PNG/WebP/JPG, rejects >2048px/malformed with clear notice,
        //    persists `mode: "sticker_2d"` sidecar, and cleans up on RemoveWardrobeAccessory!
        let bad_sticker_path = profile_dir.join("not_an_image.png");
        fs::write(&bad_sticker_path, b"<svg>bad</svg>").unwrap();
        let bad_stk_fx = core.on_panel_command(PanelCommand::ImportWardrobeSticker {
            path: bad_sticker_path.to_string_lossy().into_owned(),
            slot: WardrobeSlot::Neck,
            name: None,
        });
        assert_eq!(bad_stk_fx, vec![DaemonEffect::BroadcastSnapshot]);
        assert!(core
            .snapshot()
            .wardrobe_notice
            .as_deref()
            .is_some_and(|n| n.contains("导入失败") && n.contains("PNG")));
        assert_eq!(core.wardrobe.equipped_slot(WardrobeSlot::Neck), None);

        let mut oversized_png = Vec::new();
        image::RgbaImage::from_pixel(2049, 8, image::Rgba([0xFF, 0x44, 0x88, 0xFF]))
            .write_to(
                &mut std::io::Cursor::new(&mut oversized_png),
                image::ImageFormat::Png,
            )
            .unwrap();
        let oversized_file = profile_dir.join("too_wide.png");
        fs::write(&oversized_file, &oversized_png).unwrap();
        let over_fx = core.on_panel_command(PanelCommand::ImportWardrobeSticker {
            path: oversized_file.to_string_lossy().into_owned(),
            slot: WardrobeSlot::Neck,
            name: None,
        });
        assert_eq!(over_fx, vec![DaemonEffect::BroadcastSnapshot]);
        assert!(core
            .snapshot()
            .wardrobe_notice
            .as_deref()
            .is_some_and(|n| n.contains("2048")));

        let mut valid_png_bytes = Vec::new();
        image::RgbaImage::from_pixel(16, 16, image::Rgba([0xFF, 0x44, 0x88, 0xF0]))
            .write_to(
                &mut std::io::Cursor::new(&mut valid_png_bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        let sticker_file = profile_dir.join("ruby_heart.png");
        fs::write(&sticker_file, &valid_png_bytes).unwrap();

        let stk_fx = core.on_panel_command(PanelCommand::ImportWardrobeSticker {
            path: format!("file://{}", sticker_file.display()),
            slot: WardrobeSlot::Neck,
            name: Some("红心贴纸".to_string()),
        });
        assert!(stk_fx.contains(&DaemonEffect::SaveWardrobe));
        assert!(stk_fx.contains(&DaemonEffect::BroadcastSnapshot));
        assert_eq!(core.wardrobe.imported_sidecar_accessories(None).len(), 1);
        let stk_imported = core.wardrobe.imported_sidecar_accessories(None)[0].clone();
        assert_eq!(stk_imported.community_mode.as_deref(), Some("sticker_2d"));
        assert_eq!(
            core.wardrobe.equipped_slot(WardrobeSlot::Neck),
            Some(stk_imported.accessory_id.as_str())
        );

        let stk_sidecar_path =
            accessory_sidecar_path_in(profile_dir, &stk_imported.accessory_id).unwrap();
        assert!(stk_sidecar_path.is_file());

        let rm_stk_fx = core.on_panel_command(PanelCommand::RemoveWardrobeAccessory {
            item_id: stk_imported.id,
        });
        assert!(rm_stk_fx.contains(&DaemonEffect::SaveWardrobe));
        assert_eq!(core.wardrobe.equipped_slot(WardrobeSlot::Neck), None);
        assert!(core.wardrobe.imported_accessories.is_empty());
        assert!(!stk_sidecar_path.exists());
    }

    #[test]
    fn pet_context_menu_dismisses_inline_chat_respects_click_through_lock_and_dispatches_main_and_guest_actions(
    ) {
        use kurocat_core::{all_breeds, ContextMenuEntry, ContextMenuKey, ContextMenuSection};

        let mut core = sample_core_with_extra();
        let _ = core.on_wayland_event(WaylandEvent::OutputLogicalSizeChanged {
            width: 1920,
            height: 1080,
        });
        core.settings.x = Some(600);
        core.settings.y = Some(400);

        // 1. Click-through lock prevents opening the Pet Context Menu
        let _ = core.on_panel_command(PanelCommand::SetClickThroughLocked { locked: true });
        assert!(core
            .on_wayland_event(WaylandEvent::ContextMenuRequested {
                surface: SurfaceId::Main,
                x: 150.0,
                y: 160.0,
                serial: 10,
            })
            .is_empty());
        assert!(core.active_context_menu.is_none());
        let _ = core.on_panel_command(PanelCommand::SetClickThroughLocked { locked: false });

        // 2. Open inline chat on Main, then right-click -> automatically dismisses unsubmitted inline chat!
        let open_chat_fx = core.on_wayland_event(WaylandEvent::SurfaceClicked {
            surface: SurfaceId::Main,
            zone: HitZone::Keyboard,
        });
        assert!(
            open_chat_fx.contains(&DaemonEffect::shell(ShellCommand::SetInlineChat {
                surface: SurfaceId::Main,
                active: true,
            }))
        );
        assert_eq!(core.active_inline_chat, Some(SurfaceId::Main));

        let open_menu_fx = core.on_wayland_event(WaylandEvent::ContextMenuRequested {
            surface: SurfaceId::Main,
            x: 148.0,
            y: 172.0,
            serial: 77,
        });
        assert_eq!(core.active_inline_chat, None);
        assert!(
            core.pet.active_bubble.is_none(),
            "dismissing inline chat on right-click must not submit any speech bubble"
        );
        assert_eq!(
            open_menu_fx[0],
            DaemonEffect::shell(ShellCommand::SetInlineChat {
                surface: SurfaceId::Main,
                active: false,
            })
        );
        assert!(matches!(
            &open_menu_fx[1],
            DaemonEffect::Shell(cmd) if matches!(
                cmd.as_ref(),
                ShellCommand::OpenContextMenu {
                    surface: SurfaceId::Main,
                    serial: 77,
                    ..
                }
            )
        ));

        // Helper to click an action row by predicate on a freshly opened Main or Guest context menu
        let click_action_on = |core: &mut DaemonCore,
                               surface: SurfaceId,
                               expand: Option<ContextMenuSection>,
                               target_action: ContextMenuAction|
         -> Vec<DaemonEffect> {
            let _ = core.on_wayland_event(WaylandEvent::ContextMenuRequested {
                surface,
                x: 120.0,
                y: 130.0,
                serial: 99,
            });
            if let Some(sec) = expand {
                let (_, menu) = core.active_context_menu.as_ref().expect("menu open");
                let layout = layout_context_menu(menu);
                let header_idx = menu
                    .entries()
                    .iter()
                    .position(|e| {
                        e.as_item()
                            .is_some_and(|i| i.action == ContextMenuAction::ToggleSection(sec))
                    })
                    .expect("section header");
                let r = layout.row_rect(header_idx).unwrap();
                let expand_fx = core.on_wayland_event(WaylandEvent::ContextMenuPointerClick {
                    x: f64::from(r.x + 20),
                    y: f64::from(r.y + r.height / 2),
                });
                assert!(
                    core.active_context_menu.is_some(),
                    "toggling inline accordion must keep single popup open"
                );
                assert!(expand_fx.iter().any(|fx| matches!(
                        fx,
                        DaemonEffect::Shell(cmd) if matches!(cmd.as_ref(), ShellCommand::UpdateContextMenu { .. })
                    )));
            }
            let (_, menu) = core.active_context_menu.as_ref().expect("menu open");
            let layout = layout_context_menu(menu);
            let idx = menu
                .entries()
                .iter()
                .position(|e| matches!(e, ContextMenuEntry::Item(i) if i.action == target_action))
                .unwrap_or_else(|| panic!("missing menu action {target_action:?}"));
            let r = layout.row_rect(idx).unwrap();
            let fx = core.on_wayland_event(WaylandEvent::ContextMenuPointerClick {
                x: f64::from(r.x + 24),
                y: f64::from(r.y + r.height / 2),
            });
            assert!(
                core.active_context_menu.is_none(),
                "selecting leaf action {target_action:?} must dismiss menu"
            );
            assert!(fx.contains(&DaemonEffect::shell(ShellCommand::CloseContextMenu)));
            fx
        };

        // 3. Main cat menu: Open Settings / Wardrobe / Visit deep-link PanelTabTarget
        for tab in [
            PanelTabTarget::Settings,
            PanelTabTarget::Wardrobe,
            PanelTabTarget::Visit,
        ] {
            let fx = click_action_on(
                &mut core,
                SurfaceId::Main,
                None,
                ContextMenuAction::OpenPanelTab(tab),
            );
            assert!(fx.contains(&DaemonEffect::open_panel_tab(tab)));
        }

        // Toggle 2D -> 3D -> 2D
        assert_eq!(core.active_render_mode, RenderMode::TwoD);
        let fx_3d = click_action_on(
            &mut core,
            SurfaceId::Main,
            None,
            ContextMenuAction::SetRenderMode(RenderMode::ThreeD),
        );
        assert!(fx_3d.contains(&DaemonEffect::SetRenderMode(RenderMode::ThreeD)));
        assert_eq!(core.active_render_mode, RenderMode::ThreeD);
        let fx_2d = click_action_on(
            &mut core,
            SurfaceId::Main,
            None,
            ContextMenuAction::SetRenderMode(RenderMode::TwoD),
        );
        assert!(fx_2d.contains(&DaemonEffect::SetRenderMode(RenderMode::TwoD)));
        assert_eq!(core.active_render_mode, RenderMode::TwoD);

        // Inline Breed picker (all 8 breeds) & Inline Expression picker (all 8 expressions)
        for breed in all_breeds() {
            let _ = click_action_on(
                &mut core,
                SurfaceId::Main,
                Some(ContextMenuSection::Breed),
                ContextMenuAction::SetBreed(breed.id.to_string()),
            );
            assert_eq!(core.settings.cat_breed, breed.id);
        }
        for expr in PetExpression::ALL {
            let _ = click_action_on(
                &mut core,
                SurfaceId::Main,
                Some(ContextMenuSection::Expression),
                ContextMenuAction::SetExpression(expr),
            );
            assert_eq!(core.pet.expression, expr);
        }

        // Pause Input, Mute Audio, Reset Position, Hide Pet, Click-Through Lock, Quit
        let _ = click_action_on(
            &mut core,
            SurfaceId::Main,
            None,
            ContextMenuAction::SetPaused(true),
        );
        assert!(core.pet.paused);
        let _ = click_action_on(
            &mut core,
            SurfaceId::Main,
            None,
            ContextMenuAction::SetSoundMuted(true),
        );
        assert!(core.settings.sound_muted);
        let _ = click_action_on(
            &mut core,
            SurfaceId::Main,
            None,
            ContextMenuAction::ResetPosition,
        );
        assert_eq!((core.settings.x, core.settings.y), (None, None));

        // Keyboard navigation (`Down` -> `Enter` on row 0 Open Settings; `Escape` dismiss)
        let _ = core.on_wayland_event(WaylandEvent::ContextMenuRequested {
            surface: SurfaceId::Main,
            x: 80.0,
            y: 90.0,
            serial: 101,
        });
        let _ = core.on_wayland_event(WaylandEvent::ContextMenuKey {
            key: ContextMenuKey::Down,
        });
        let key_act_fx = core.on_wayland_event(WaylandEvent::ContextMenuKey {
            key: ContextMenuKey::Activate,
        });
        assert!(key_act_fx.contains(&DaemonEffect::open_panel_tab(PanelTabTarget::Settings)));
        assert!(core.active_context_menu.is_none());

        let _ = core.on_wayland_event(WaylandEvent::ContextMenuRequested {
            surface: SurfaceId::Main,
            x: 80.0,
            y: 90.0,
            serial: 102,
        });
        let esc_fx = core.on_wayland_event(WaylandEvent::ContextMenuKey {
            key: ContextMenuKey::Escape,
        });
        assert_eq!(
            esc_fx,
            vec![DaemonEffect::shell(ShellCommand::CloseContextMenu)]
        );
        assert!(core.active_context_menu.is_none());

        let _ = click_action_on(&mut core, SurfaceId::Main, None, ContextMenuAction::HidePet);
        assert!(!core.pet_visible);
        let _ = core.on_panel_command(PanelCommand::SetPetVisible { visible: true });

        let quit_fx = click_action_on(&mut core, SurfaceId::Main, None, ContextMenuAction::Quit);
        assert!(quit_fx.contains(&DaemonEffect::Shutdown));

        // 4. Guest cat menu: attach VisitGuest and test Pet Guest, 6 CompanionProps, 7 GuestDockModes,
        //    Guest Typing Feedback toggle, Open Visit Panel, and Disconnect Visit!
        let room = VisitRoomInfo {
            room_id: "room-ctx-guest".to_string(),
            role: VisitRoomRole::Host,
            mode: VisitHubMode::Desk,
            peer: VisitPeerProfile {
                uid: "KC-9P4Q2W8".to_string(),
                nick: "糯米".to_string(),
                breed: "ragdoll".to_string(),
            },
            matched: false,
            anonymous: false,
            free_chat_unlocked: true,
            match_vibe: "any".to_string(),
            auto_start_vibe: None,
            suggested_vibe: None,
            suggested_by: None,
        };
        let _ = core.on_visit_event(VisitEvent::RoomJoined {
            room,
            peer_appearance: None,
        });
        assert!(core.guest.is_some());

        let pet_guest_fx = click_action_on(
            &mut core,
            SurfaceId::VisitGuest,
            None,
            ContextMenuAction::PetGuest,
        );
        assert!(pet_guest_fx.contains(&DaemonEffect::PlaySound(SoundCue::PetClick)));
        assert!(
            pet_guest_fx.contains(&DaemonEffect::visit(VisitCommand::SendPet {
                kind: VisitPetKind::Head,
            }))
        );

        for prop in CompanionProp::ALL {
            let _ = click_action_on(
                &mut core,
                SurfaceId::VisitGuest,
                Some(ContextMenuSection::CompanionProp),
                ContextMenuAction::SetCompanionProp(prop),
            );
            assert_eq!(core.visit.my_prop, prop);
            assert_eq!(core.visit.guest_prop, prop);
            assert_eq!(core.guest.as_ref().unwrap().prop, prop);
        }

        for mode in GuestDockMode::ALL {
            let _ = click_action_on(
                &mut core,
                SurfaceId::VisitGuest,
                Some(ContextMenuSection::DockMode),
                ContextMenuAction::SetDockMode(mode),
            );
            assert_eq!(core.visit.dock_mode, mode);
            assert_eq!(core.guest.as_ref().unwrap().dock_mode, mode);
        }

        let prev_typing = core.settings.visit_guest_show_typing;
        let _ = click_action_on(
            &mut core,
            SurfaceId::VisitGuest,
            None,
            ContextMenuAction::SetGuestTypingFeedback(!prev_typing),
        );
        assert_eq!(core.settings.visit_guest_show_typing, !prev_typing);

        let open_visit_fx = click_action_on(
            &mut core,
            SurfaceId::VisitGuest,
            None,
            ContextMenuAction::OpenPanelTab(PanelTabTarget::Visit),
        );
        assert!(open_visit_fx.contains(&DaemonEffect::open_panel_tab(PanelTabTarget::Visit)));

        let disc_fx = click_action_on(
            &mut core,
            SurfaceId::VisitGuest,
            None,
            ContextMenuAction::DisconnectVisit,
        );
        assert!(core.guest.is_none());
        assert_eq!(core.visit.phase, VisitSessionPhase::Idle);
        assert!(disc_fx.contains(&DaemonEffect::shell(ShellCommand::DetachGuest)));
        assert!(disc_fx.contains(&DaemonEffect::visit(VisitCommand::Disconnect)));
    }

    #[tokio::test]
    async fn panel_process_manager_builds_tab_cli_args_and_focuses_connected_panel_over_ipc() {
        use kurocat_panel::{PanelIpcClient, PanelIpcEvent};

        let sock = PathBuf::from("/tmp/kurocat-test-args.sock");
        assert_eq!(
            build_panel_spawn_args(&sock, None),
            vec![
                std::ffi::OsString::from("--panel"),
                std::ffi::OsString::from("--socket"),
                std::ffi::OsString::from("/tmp/kurocat-test-args.sock"),
            ]
        );
        assert_eq!(
            build_panel_spawn_args(&sock, Some(PanelTabTarget::Wardrobe)),
            vec![
                std::ffi::OsString::from("--panel"),
                std::ffi::OsString::from("--socket"),
                std::ffi::OsString::from("/tmp/kurocat-test-args.sock"),
                std::ffi::OsString::from("--tab"),
                std::ffi::OsString::from("wardrobe"),
            ]
        );

        let dir = tempfile::tempdir().expect("tempdir");
        let live_sock = dir.path().join("kurocat-mgr-focus.sock");
        let mut server = PanelIpcServer::bind_at(&live_sock, DaemonSnapshot::default())
            .expect("bind PanelIpcServer");
        let mut client = PanelIpcClient::connect_at_async(&live_sock)
            .await
            .expect("connect PanelIpcClient");

        // Drain initial welcome snapshot so server registers connected_clients == 1
        let first = tokio::time::timeout(Duration::from_secs(2), client.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(first, PanelIpcEvent::Snapshot(_)));
        assert_eq!(server.connected_clients(), 1);

        // Calling open_panel while a client is already connected skips spawning (`Ok(false)`)
        // and immediately pushes `FocusTab(Visit)` over the Unix socket!
        let mut mgr = PanelProcessManager::new(live_sock);
        let spawned = mgr
            .open_panel(&server, Some(PanelTabTarget::Visit))
            .expect("open_panel");
        assert!(!spawned);

        let focused_ev = tokio::time::timeout(Duration::from_secs(2), client.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(focused_ev, PanelIpcEvent::FocusTab(PanelTabTarget::Visit));

        client.disconnect();
        server.shutdown();
    }

    #[test]
    fn visit_wardrobe_and_nametag_sync_bidirectionally_broadcast_live_v_skin_and_skip_unknown_remote_ids(
    ) {
        use kurocat_core::wardrobe::{WardrobeImportedAccessory, WardrobeTransform};
        use kurocat_visit::{VisitPeerProfile, VisitRoomInfo, VisitRoomRole};

        let dir = tempfile::tempdir().expect("temp profile dir");
        let mut settings = ProfileSettings {
            cat_breed: "ragdoll".to_string(),
            ..Default::default()
        };
        settings.set_collar_color(CollarColor::Blue);
        settings.extra.insert(
            "catNameTags".to_string(),
            json!({
                "ragdoll": {
                    "hidden": false,
                    "name": "糯米",
                    "material": "rose"
                }
            }),
        );

        let mut core = DaemonCore::new(
            settings,
            "KC-7K9M3P2".to_string(),
            InputAccessStatus::NoDevices,
        )
        .with_profile_dir(dir.path());

        // 1. Fresh default profile reports `"2d"` renderMode and local nameTag + empty built-in accessories
        let app0 = core.local_visit_appearance();
        assert_eq!(app0.render_mode, Some(VisitRenderDim::TwoD));
        assert_eq!(app0.collar, VisitCollarColor::Blue);
        assert!(app0.name_tag.enabled);
        assert_eq!(app0.name_tag.name, "糯米");
        assert_eq!(app0.name_tag.material.as_deref(), Some("rose"));
        assert_eq!(
            app0.accessories
                .as_ref()
                .and_then(|a| a.head_top.as_deref()),
            None
        );

        // 2. Join an active Visit room with a peer carrying BOTH recognized built-in items (`fish-clip`,
        //    `heart-blush`, `headset`, clamped transforms) AND unknown remote custom/Plaza IDs on `neck`
        //    plus `communityCodes` / `customSlotShortCodes`!
        let mut peer_app = VisitCatAppearance::from_breed("calico", Some("小三花"));
        peer_app.collar = VisitCollarColor::Pink;
        peer_app.name_tag.material = Some("gold".to_string());
        peer_app.render_mode = Some(VisitRenderDim::ThreeD);
        let mut peer_acc = VisitAccessoryPayload {
            head_top: Some("fish-clip".to_string()),
            head_top_color: Some("#48b8e8".to_string()),
            head_top_accent: Some("#ffe27a".to_string()),
            face: Some("heart-blush".to_string()),
            neck: Some("community:unknown-plaza-bell-999".to_string()),
            neck_color: Some("#ff0000".to_string()),
            headset: Some(true),
            ..Default::default()
        };
        peer_acc.transforms.insert(
            "headTop".to_string(),
            WardrobeTransform::new(0.20, -0.10, 1.25),
        );
        peer_acc
            .transforms
            .insert("neck".to_string(), WardrobeTransform::new(0.50, 0.50, 1.50));
        peer_acc
            .community_codes
            .insert("neck".to_string(), "KC3D-UNKNOWN".to_string());
        peer_acc
            .custom_slot_short_codes
            .insert("face".to_string(), "KC2D-CUSTOM1".to_string());
        peer_app.accessories = Some(peer_acc);

        let room = VisitRoomInfo {
            room_id: "room-38".to_string(),
            role: VisitRoomRole::Host,
            mode: VisitHubMode::Desk,
            peer: VisitPeerProfile {
                uid: "KC-9P4Q2W8".to_string(),
                nick: "三花猫友".to_string(),
                breed: "calico".to_string(),
            },
            matched: false,
            anonymous: false,
            free_chat_unlocked: true,
            match_vibe: "chill".to_string(),
            auto_start_vibe: None,
            suggested_vibe: None,
            suggested_by: None,
        };
        let join_fx = core.on_visit_event(VisitEvent::RoomJoined {
            room,
            peer_appearance: Some(peer_app),
        });

        assert_eq!(core.visit.phase, VisitSessionPhase::Visiting);
        assert!(core.wardrobe_notice.is_none());
        assert!(core.visit.notice.is_none());

        let guest = core.guest.as_ref().expect("guest attached");
        assert_eq!(guest.breed, "calico");
        assert_eq!(guest.collar_color, CollarColor::Pink);
        assert_eq!(guest.name_tag.as_deref(), Some("小三花"));
        assert_eq!(guest.name_tag_material, NameTagMaterial::Gold);
        assert_eq!(
            guest.wardrobe.equipped_slot(WardrobeSlot::HeadTop),
            Some("fish-clip")
        );
        assert_eq!(
            guest.wardrobe.equipped_slot(WardrobeSlot::Face),
            Some("heart-blush")
        );
        // Unknown remote Plaza ID on `neck` and its transform were silently skipped!
        assert_eq!(guest.wardrobe.equipped_slot(WardrobeSlot::Neck), None);
        assert!(!guest.wardrobe.transforms.contains_key("neck"));
        assert!(guest.wardrobe.headset_enabled());
        assert_eq!(
            guest.wardrobe.slot_transform(WardrobeSlot::HeadTop),
            WardrobeTransform::new(0.20, -0.10, 1.25)
        );

        // Attached GuestPetScene carries the synced wardrobe and fish name tag
        let attached_scene = join_fx
            .iter()
            .find_map(|fx| match fx {
                DaemonEffect::Shell(cmd) => match cmd.as_ref() {
                    ShellCommand::AttachGuest { scene, .. } => Some(scene.as_ref()),
                    _ => None,
                },
                _ => None,
            })
            .expect("AttachGuest effect");
        let RenderScene::Guest(gs) = attached_scene else {
            panic!("expected GuestPetScene");
        };
        assert_eq!(gs.name_tag.as_deref(), Some("小三花"));
        assert_eq!(gs.name_tag_material, NameTagMaterial::Gold);
        assert_eq!(
            gs.wardrobe.equipped_slot(WardrobeSlot::HeadTop),
            Some("fish-clip")
        );
        assert_eq!(
            gs.wardrobe.equipped_slot(WardrobeSlot::Face),
            Some("heart-blush")
        );
        assert_eq!(gs.wardrobe.equipped_slot(WardrobeSlot::Neck), None);
        assert!(gs.wardrobe.headset_enabled());

        // Helper to extract outbound `VisitCommand::SendSkin` payload
        let extract_sent_skin = |effects: &[DaemonEffect]| -> Option<VisitCatAppearance> {
            effects.iter().find_map(|fx| match fx {
                DaemonEffect::Visit(cmd) => match cmd.as_ref() {
                    VisitCommand::SendSkin { appearance } => Some(appearance.clone()),
                    _ => None,
                },
                _ => None,
            })
        };

        // 3. Live wardrobe mutations & renderMode switch during active Visit immediately emit `v_skin`!
        let fx_mode = core.on_panel_command(PanelCommand::SetRenderMode {
            mode: RenderMode::ThreeD,
        });
        let skin_mode = extract_sent_skin(&fx_mode).expect("SetRenderMode must emit v_skin");
        assert_eq!(skin_mode.render_mode, Some(VisitRenderDim::ThreeD));

        let fx_equip = core.on_panel_command(PanelCommand::EquipWardrobeSlot {
            slot: WardrobeSlot::HeadTop,
            item_id: Some("fish-clip".to_string()),
        });
        let skin_equip = extract_sent_skin(&fx_equip).expect("EquipWardrobeSlot must emit v_skin");
        assert_eq!(
            skin_equip
                .accessories
                .as_ref()
                .and_then(|a| a.head_top.as_deref()),
            Some("fish-clip")
        );

        let fx_hs = core.on_panel_command(PanelCommand::SetWardrobeHeadset { enabled: true });
        let skin_hs = extract_sent_skin(&fx_hs).expect("SetWardrobeHeadset must emit v_skin");
        assert_eq!(
            skin_hs.accessories.as_ref().and_then(|a| a.headset),
            Some(true)
        );

        let fx_col = core.on_panel_command(PanelCommand::SetWardrobeSlotColor {
            slot: WardrobeSlot::HeadTop,
            color: "#3D7FD6".to_string(),
            accent: Some("#FFE066".to_string()),
        });
        let skin_col = extract_sent_skin(&fx_col).expect("SetWardrobeSlotColor must emit v_skin");
        assert_eq!(
            skin_col
                .accessories
                .as_ref()
                .and_then(|a| a.head_top_color.as_deref()),
            Some("#3d7fd6")
        );

        let fx_tf = core.on_panel_command(PanelCommand::SetWardrobeTransform {
            slot: WardrobeSlot::HeadTop,
            transform: WardrobeTransform::new(0.30, -0.20, 1.40),
        });
        let skin_tf = extract_sent_skin(&fx_tf).expect("SetWardrobeTransform must emit v_skin");
        assert_eq!(
            skin_tf
                .accessories
                .as_ref()
                .and_then(|a| a.transforms.get("headTop"))
                .copied(),
            Some(WardrobeTransform::new(0.30, -0.20, 1.40))
        );

        let fx_rst = core.on_panel_command(PanelCommand::ResetWardrobeSlot {
            slot: WardrobeSlot::HeadTop,
        });
        let skin_rst = extract_sent_skin(&fx_rst).expect("ResetWardrobeSlot must emit v_skin");
        assert!(!skin_rst
            .accessories
            .as_ref()
            .unwrap()
            .transforms
            .contains_key("headTop"));

        // Equipping a local custom `.glb` entry never leaks local sidecar IDs onto outbound `v_skin`,
        // and removing it emits `v_skin` cleanly during active Visit!
        core.wardrobe
            .imported_accessories
            .push(WardrobeImportedAccessory {
                id: "local-crown-1".to_string(),
                source_skin_id: None,
                dimension: Some("3d".to_string()),
                slot: "neck".to_string(),
                accessory_id: "community:local-secret-path-crown".to_string(),
                name: "本地皇冠".to_string(),
                short_code: None,
                community_mode: Some("glb_3d".to_string()),
                has_community_spec: true,
                color: None,
                accent: None,
                transform: None,
                has_custom_image: false,
                image_hash: None,
                imported_at: 1,
                extra: serde_json::Map::new(),
            });
        let fx_local_glb = core.on_panel_command(PanelCommand::EquipWardrobeSlot {
            slot: WardrobeSlot::Neck,
            item_id: Some("community:local-secret-path-crown".to_string()),
        });
        let skin_local_glb =
            extract_sent_skin(&fx_local_glb).expect("equipping local glb emits updated v_skin");
        assert_eq!(
            skin_local_glb
                .accessories
                .as_ref()
                .and_then(|a| a.neck.as_deref()),
            None,
            "local-only .glb sidecar ID must never leak onto outbound Visit wire payload"
        );

        let fx_rm = core.on_panel_command(PanelCommand::RemoveWardrobeAccessory {
            item_id: "local-crown-1".to_string(),
        });
        assert!(
            extract_sent_skin(&fx_rm).is_some(),
            "RemoveWardrobeAccessory during active Visit must emit v_skin"
        );

        // 4. Live inbound `RemoteSkin` (`v_skin`) updates guest built-ins & name tag while skipping unknown IDs
        let mut live_remote = VisitCatAppearance::from_breed("siamese", Some("暹罗豆豆"));
        live_remote.name_tag.material = Some("cobalt".to_string());
        live_remote.accessories = Some(VisitAccessoryPayload {
            head_top: Some("custom-local-file:/home/alice/hat.glb".to_string()),
            face: Some("round-glasses".to_string()),
            neck: Some("red-bowtie".to_string()),
            neck_color: Some("#1b1f2a".to_string()),
            neck_accent: Some("#52f7d4".to_string()),
            headset: Some(false),
            ..Default::default()
        });
        let remote_fx = core.on_visit_event(VisitEvent::RemoteSkin {
            appearance: Some(live_remote),
        });
        assert!(remote_fx.iter().any(|fx| matches!(
            fx,
            DaemonEffect::Shell(cmd)
                if matches!(
                    cmd.as_ref(),
                    ShellCommand::UpdateScene {
                        surface: SurfaceId::VisitGuest,
                        ..
                    }
                )
        )));
        let updated_guest = core.guest.as_ref().unwrap();
        assert_eq!(updated_guest.breed, "siamese");
        assert_eq!(updated_guest.name_tag.as_deref(), Some("暹罗豆豆"));
        assert_eq!(updated_guest.name_tag_material, NameTagMaterial::Cobalt);
        assert_eq!(
            updated_guest.wardrobe.equipped_slot(WardrobeSlot::HeadTop),
            None,
            "unknown remote custom file/ID on headTop must be silently skipped"
        );
        assert_eq!(
            updated_guest.wardrobe.equipped_slot(WardrobeSlot::Face),
            Some("round-glasses")
        );
        assert_eq!(
            updated_guest.wardrobe.equipped_slot(WardrobeSlot::Neck),
            Some("red-bowtie")
        );
        assert_eq!(
            updated_guest.wardrobe.slot_color(WardrobeSlot::Neck),
            Some("#1b1f2a")
        );
        assert!(!updated_guest.wardrobe.headset_enabled());
    }

    #[test]
    fn daemon_core_plush_fur_3d_toggle_updates_main_and_guest_scenes_and_preserves_unknown_extra_fields(
    ) {
        use kurocat_visit::{VisitPeerProfile, VisitRoomInfo, VisitRoomRole};

        let dir = tempfile::tempdir().expect("temp profile dir");
        let mut settings = ProfileSettings {
            cat_breed: "ragdoll".to_string(),
            render_mode: "3d".to_string(),
            ..Default::default()
        };
        settings
            .extra
            .insert("customUpstreamField".to_string(), json!([1, 2, 3]));

        let mut core = DaemonCore::new(
            settings,
            "KC-7K9M3P2".to_string(),
            InputAccessStatus::NoDevices,
        )
        .with_profile_dir(dir.path());

        // Attach a visiting fluffy Snow White guest
        let _ = core.on_visit_event(VisitEvent::RoomJoined {
            room: VisitRoomInfo {
                room_id: "room-plush-39".to_string(),
                role: VisitRoomRole::Host,
                mode: VisitHubMode::Desk,
                peer: VisitPeerProfile {
                    uid: "KC-2B4D6F8".to_string(),
                    nick: "雪球".to_string(),
                    breed: "white".to_string(),
                },
                matched: false,
                anonymous: false,
                free_chat_unlocked: true,
                match_vibe: "chill".to_string(),
                auto_start_vibe: None,
                suggested_vibe: None,
                suggested_by: None,
            },
            peer_appearance: None,
        });

        match core.build_main_scene() {
            RenderScene::Main(main) => assert!(main.plush_fur_3d),
            other => panic!("expected Main scene, got {other:?}"),
        }
        match core.build_guest_scene(core.guest.as_ref().unwrap()) {
            RenderScene::Guest(gs) => assert!(gs.plush_fur_3d),
            other => panic!("expected Guest scene, got {other:?}"),
        }

        // Disable 3D plush fur via PanelCommand::SetPlushFur3d
        let fx = core.on_panel_command(PanelCommand::SetPlushFur3d { enabled: false });
        assert!(!core.settings.plush_fur_3d_enabled());
        assert!(fx.contains(&DaemonEffect::SaveSettings));
        assert!(fx.contains(&DaemonEffect::BroadcastSnapshot));
        assert!(fx.iter().any(|e| matches!(
            e,
            DaemonEffect::Shell(cmd)
                if matches!(
                    cmd.as_ref(),
                    ShellCommand::UpdateScene {
                        surface: SurfaceId::Main,
                        scene
                    } if matches!(scene.as_ref(), RenderScene::Main(m) if !m.plush_fur_3d)
                )
        )));
        assert!(fx.iter().any(|e| matches!(
            e,
            DaemonEffect::Shell(cmd)
                if matches!(
                    cmd.as_ref(),
                    ShellCommand::UpdateScene {
                        surface: SurfaceId::VisitGuest,
                        scene
                    } if matches!(scene.as_ref(), RenderScene::Guest(g) if !g.plush_fur_3d)
                )
        )));

        // Persist to disk, reload, and verify lossless round-trip + preservation across UpdateSettings
        save_settings_in(dir.path(), &core.settings).expect("save settings.json");
        let reloaded = load_settings_or_default_in(dir.path());
        assert!(!reloaded.plush_fur_3d_enabled());
        assert_eq!(
            reloaded.extra.get("customUpstreamField"),
            Some(&json!([1, 2, 3]))
        );

        // An incoming UpdateSettings that omits `plushFur3d` from `extra` preserves daemon's `plushFur3d`
        let mut partial = reloaded.clone();
        partial.extra.remove(EXTRA_KEY_PLUSH_FUR_3D);
        partial.scale = 1.15;
        let _ = core.on_panel_command(PanelCommand::UpdateSettings {
            settings: Box::new(partial),
        });
        assert!(
            !core.settings.plush_fur_3d_enabled(),
            "UpdateSettings omitting plushFur3d must preserve existing daemon plushFur3d setting"
        );
        assert_eq!(
            core.settings.extra.get("customUpstreamField"),
            Some(&json!([1, 2, 3]))
        );
    }

    #[test]
    fn strict_niri_ipc_over_foreign_toplevel_priority_and_foreign_toplevel_0_fps_hiding() {
        use std::collections::{BTreeMap, BTreeSet};
        use tempfile::tempdir;

        let dir = tempdir().expect("create temp profile dir");
        let mut core = sample_core_with_extra();
        core.settings.yield_on_fullscreen = true;
        core.settings
            .set_niri_hide_app_ids(vec!["mpv".to_string(), "OBS".to_string()]);

        let edp1 = ConnectedOutput {
            name: "eDP-1".to_string(),
            description: Some("Internal".to_string()),
            logical_width: 1440,
            logical_height: 900,
            scale: 2.0,
        };
        let dp2 = ConnectedOutput {
            name: "DP-2".to_string(),
            description: Some("External".to_string()),
            logical_width: 2560,
            logical_height: 1440,
            scale: 1.5,
        };
        let _ = core.on_wayland_event(WaylandEvent::OutputsChanged {
            outputs: vec![edp1, dp2],
            active_output: Some("eDP-1".to_string()),
        });
        assert_eq!(
            core.snapshot().compositor_awareness_backend,
            CompositorAwarenessBackend::None
        );
        assert!(!core.snapshot().compositor_awareness_active);

        // 1. Hyprland / Sway / River / LabWC: `zwlr_foreign_toplevel_management_v1` binds first
        let ft_boot_fx = core.on_wayland_event(WaylandEvent::ForeignToplevelAwarenessChanged {
            state: CompositorAwarenessState {
                available: true,
                overview_open: false,
                fullscreen_outputs: BTreeSet::new(),
                focused_app_id: Some("foot".to_string()),
                active_output_app_ids: BTreeMap::new(),
            },
        });
        assert_eq!(ft_boot_fx, vec![DaemonEffect::BroadcastSnapshot]);
        assert_eq!(
            core.snapshot().compositor_awareness_backend,
            CompositorAwarenessBackend::ForeignToplevel
        );
        assert!(core.snapshot().compositor_awareness_active);
        assert!(!core.snapshot().niri_awareness_available());
        assert!(!core.is_compositor_hidden());

        // 2. Foreign-toplevel fullscreen on OTHER output (DP-2) leaves pet visible on eDP-1;
        //    fullscreen on active output (eDP-1) hides pet at 0 FPS!
        assert!(core
            .on_wayland_event(WaylandEvent::ForeignToplevelAwarenessChanged {
                state: CompositorAwarenessState {
                    available: true,
                    overview_open: false,
                    fullscreen_outputs: BTreeSet::from(["DP-2".to_string()]),
                    focused_app_id: Some("foot".to_string()),
                    active_output_app_ids: BTreeMap::new(),
                },
            })
            .is_empty());
        assert!(!core.is_compositor_hidden());

        let ft_fs_hide = core.on_wayland_event(WaylandEvent::ForeignToplevelAwarenessChanged {
            state: CompositorAwarenessState {
                available: true,
                overview_open: false,
                fullscreen_outputs: BTreeSet::from(["eDP-1".to_string()]),
                focused_app_id: Some("firefox".to_string()),
                active_output_app_ids: BTreeMap::new(),
            },
        });
        assert!(core.is_compositor_hidden());
        assert_eq!(core.recommended_frame_interval(), None);
        assert!(core.on_tick(0.033).is_empty());
        assert!(
            ft_fs_hide.contains(&DaemonEffect::shell(ShellCommand::SetSurfaceVisible {
                surface: SurfaceId::Main,
                visible: false,
            }))
        );

        // 3. Foreign-toplevel focused (`activated`) hidden app (`MPV`) keeps pet hidden at 0 FPS;
        //    switching focus to `foot` (even while OBS sits unfocused in background) restores cleanly!
        assert!(core
            .on_wayland_event(WaylandEvent::ForeignToplevelAwarenessChanged {
                state: CompositorAwarenessState {
                    available: true,
                    overview_open: false,
                    fullscreen_outputs: BTreeSet::new(),
                    focused_app_id: Some("MPV".to_string()),
                    active_output_app_ids: BTreeMap::new(),
                },
            })
            .is_empty());
        assert!(core.is_compositor_hidden());

        let ft_restore = core.on_wayland_event(WaylandEvent::ForeignToplevelAwarenessChanged {
            state: CompositorAwarenessState {
                available: true,
                overview_open: false,
                fullscreen_outputs: BTreeSet::new(),
                focused_app_id: Some("foot".to_string()),
                active_output_app_ids: BTreeMap::new(),
            },
        });
        assert!(!core.is_compositor_hidden());
        assert!(
            ft_restore.contains(&DaemonEffect::shell(ShellCommand::SetSurfaceVisible {
                surface: SurfaceId::Main,
                visible: true,
            }))
        );

        // 4. Both live on Niri: `$NIRI_SOCKET` connects -> strictly overrides `ForeignToplevel`!
        let niri_connect_fx = core.on_compositor_event(CompositorAwarenessState {
            available: true,
            overview_open: true,
            fullscreen_outputs: BTreeSet::new(),
            focused_app_id: Some("foot".to_string()),
            active_output_app_ids: BTreeMap::from([(
                "eDP-1".to_string(),
                vec!["foot".to_string()],
            )]),
        });
        assert_eq!(
            core.snapshot().compositor_awareness_backend,
            CompositorAwarenessBackend::NiriIpc
        );
        assert!(core.snapshot().niri_awareness_available());
        assert!(
            core.is_compositor_hidden(),
            "Niri Overview hide must take effect immediately over foreign-toplevel"
        );
        assert!(niri_connect_fx.contains(&DaemonEffect::BroadcastSnapshot));

        // Conflicting foreign-toplevel updates while Niri IPC is live MUST NOT fight or unhide!
        let conflicting_ft_fx =
            core.on_wayland_event(WaylandEvent::ForeignToplevelAwarenessChanged {
                state: CompositorAwarenessState {
                    available: true,
                    overview_open: false,
                    fullscreen_outputs: BTreeSet::new(),
                    focused_app_id: Some("alacritty".to_string()),
                    active_output_app_ids: BTreeMap::new(),
                },
            });
        assert!(
            conflicting_ft_fx.is_empty(),
            "foreign-toplevel updates must be completely shadowed while NiriIpc is live"
        );
        assert!(core.is_compositor_hidden());

        // 5. `$NIRI_SOCKET` disconnects -> falls back seamlessly to live `ForeignToplevel` state!
        let niri_drop_fx = core.on_compositor_event(CompositorAwarenessState::unavailable());
        assert_eq!(
            core.snapshot().compositor_awareness_backend,
            CompositorAwarenessBackend::ForeignToplevel
        );
        assert!(!core.is_compositor_hidden());
        assert!(niri_drop_fx.contains(&DaemonEffect::BroadcastSnapshot));
        assert!(
            niri_drop_fx.contains(&DaemonEffect::shell(ShellCommand::SetSurfaceVisible {
                surface: SurfaceId::Main,
                visible: true,
            }))
        );

        // 6. `$NIRI_SOCKET` reconnects -> resumes `NiriIpc` priority cleanly!
        let niri_rejoin_fx = core.on_compositor_event(CompositorAwarenessState {
            available: true,
            overview_open: false,
            fullscreen_outputs: BTreeSet::new(),
            focused_app_id: Some("foot".to_string()),
            active_output_app_ids: BTreeMap::from([("eDP-1".to_string(), vec!["obs".to_string()])]),
        });
        assert_eq!(
            core.snapshot().compositor_awareness_backend,
            CompositorAwarenessBackend::NiriIpc
        );
        assert!(
            core.is_compositor_hidden(),
            "Niri workspace-accurate active_output_app_ids hides unfocused obs on active workspace"
        );
        assert!(niri_rejoin_fx.contains(&DaemonEffect::BroadcastSnapshot));

        // 7. Both backends disconnect (e.g. KWin / GNOME mode) -> `None` backend, lossless `niriHideAppIds`
        let _ = core.on_compositor_event(CompositorAwarenessState::unavailable());
        let both_off_fx = core.on_wayland_event(WaylandEvent::ForeignToplevelAwarenessChanged {
            state: CompositorAwarenessState::unavailable(),
        });
        assert_eq!(
            core.snapshot().compositor_awareness_backend,
            CompositorAwarenessBackend::None
        );
        assert!(!core.snapshot().compositor_awareness_active);
        assert!(!core.is_compositor_hidden());
        assert!(both_off_fx.contains(&DaemonEffect::BroadcastSnapshot));

        save_settings_in(dir.path(), &core.settings).expect("save settings");
        let reloaded = load_settings_or_default_in(dir.path());
        assert_eq!(reloaded.niri_hide_app_ids(), vec!["mpv", "OBS"]);
    }

    #[test]
    fn set_render_mode_3d_with_immediate_2d_fallback_during_active_visit_emits_2d_v_skin_never_stale_3d(
    ) {
        use kurocat_render::{
            PresentError, PresentGeometry, PresentSurfaceId, RenderScene, RenderSurface,
            RenderedFrame, SurfacePresenter,
        };
        use kurocat_visit::VisitRenderDim;

        struct ImmediateFallbackRenderer {
            desired: RenderMode,
            active: RenderMode,
            notice: Option<String>,
        }

        impl ImmediateFallbackRenderer {
            fn new() -> Self {
                Self {
                    desired: RenderMode::TwoD,
                    active: RenderMode::TwoD,
                    notice: None,
                }
            }
        }

        impl PetRenderer for ImmediateFallbackRenderer {
            fn render_frame(
                &mut self,
                _scene: &RenderScene,
                physical_w: u32,
                physical_h: u32,
                scale: f32,
            ) -> RenderedFrame {
                RenderedFrame {
                    surface: RenderSurface::new(physical_w, physical_h),
                    logical_width: physical_w as i32,
                    logical_height: physical_h as i32,
                    scale,
                    hit_mask: Vec::new(),
                }
            }

            fn present_frame(
                &mut self,
                _scene: &RenderScene,
                _geometry: PresentGeometry,
                _presenter: &mut dyn SurfacePresenter,
            ) -> Result<(), PresentError> {
                Ok(())
            }
        }

        impl RuntimePetRenderer for ImmediateFallbackRenderer {
            fn active_mode(&self) -> RenderMode {
                self.active
            }

            fn fallback_notice(&self) -> Option<&str> {
                self.notice.as_deref()
            }

            fn set_desired_mode(&mut self, mode: RenderMode) -> bool {
                self.desired = mode;
                if mode == RenderMode::ThreeD {
                    self.active = RenderMode::TwoD;
                    self.notice = Some("immediate 3D->2D fallback".to_string());
                } else {
                    self.active = RenderMode::TwoD;
                    self.notice = None;
                }
                true
            }
        }

        struct NoopDriver;
        impl<R: PetRenderer> DaemonShellDriver<R> for NoopDriver {
            fn should_exit(&self) -> bool {
                true
            }

            fn step(
                &mut self,
                _renderer: &mut R,
                _timeout: Option<Duration>,
            ) -> Result<Vec<WaylandEvent>, WaylandError> {
                Ok(Vec::new())
            }

            fn release_all_surfaces(&mut self, renderer: &mut R) {
                renderer.release_surface(PresentSurfaceId(1));
            }

            fn shutdown(&mut self, renderer: &mut R) {
                self.release_all_surfaces(renderer);
            }
        }

        let mut core = DaemonCore::new(
            ProfileSettings::default(),
            "KC-7K9M3P2".to_string(),
            InputAccessStatus::Active {
                keyboards: 1,
                pointers: 1,
            },
        );
        let room = VisitRoomInfo {
            room_id: "room-fallback-skin".to_string(),
            role: VisitRoomRole::Host,
            mode: VisitHubMode::Desk,
            peer: VisitPeerProfile {
                uid: "KC-8P2Q9W4".to_string(),
                nick: "团子".to_string(),
                breed: "ragdoll".to_string(),
            },
            matched: false,
            anonymous: false,
            free_chat_unlocked: true,
            match_vibe: "any".to_string(),
            auto_start_vibe: None,
            suggested_vibe: None,
            suggested_by: None,
        };
        let _ = core.on_visit_event(VisitEvent::RoomJoined {
            room,
            peer_appearance: None,
        });
        assert_eq!(core.visit.phase, VisitSessionPhase::Visiting);

        let mut shell = NoopDriver;
        let mut renderer = ImmediateFallbackRenderer::new();

        // 1. SetRenderMode(ThreeD) while Visiting when renderer immediately falls back to TwoD:
        //    resolved outbound effects MUST contain only renderMode == "2d" (never stale "3d")!
        let raw_fx = core.on_panel_command(PanelCommand::SetRenderMode {
            mode: RenderMode::ThreeD,
        });
        let resolved_fx =
            resolve_effects_with_render_mode_switches(raw_fx, &mut core, &mut shell, &mut renderer);

        let sent_skins: Vec<_> = resolved_fx
            .iter()
            .filter_map(|fx| match fx {
                DaemonEffect::Visit(cmd) => match cmd.as_ref() {
                    VisitCommand::SendSkin { appearance } => Some(appearance.clone()),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        assert_eq!(
            sent_skins.len(),
            1,
            "expected exactly 1 deduplicated SendSkin"
        );
        assert_eq!(sent_skins[0].render_mode, Some(VisitRenderDim::TwoD));
        assert_eq!(core.active_render_mode, RenderMode::TwoD);
        assert_eq!(
            core.snapshot().render_fallback_notice.as_deref(),
            Some("immediate 3D->2D fallback")
        );

        // 2. UpdateSettings changing breed + renderMode: "3d" under immediate fallback also emits
        //    updated breed with renderMode: "2d" (never stale "3d")!
        let mut updated_settings = core.settings.clone();
        updated_settings.set_render_mode_enum(RenderMode::TwoD);
        let _ = resolve_effects_with_render_mode_switches(
            core.on_panel_command(PanelCommand::UpdateSettings {
                settings: Box::new(updated_settings.clone()),
            }),
            &mut core,
            &mut shell,
            &mut renderer,
        );
        updated_settings.cat_breed = "calico".to_string();
        updated_settings.set_render_mode_enum(RenderMode::ThreeD);
        let resolved_update_fx = resolve_effects_with_render_mode_switches(
            core.on_panel_command(PanelCommand::UpdateSettings {
                settings: Box::new(updated_settings),
            }),
            &mut core,
            &mut shell,
            &mut renderer,
        );
        let update_skins: Vec<_> = resolved_update_fx
            .iter()
            .filter_map(|fx| match fx {
                DaemonEffect::Visit(cmd) => match cmd.as_ref() {
                    VisitCommand::SendSkin { appearance } => Some(appearance.clone()),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        assert_eq!(update_skins.len(), 1);
        assert_eq!(update_skins[0].skin.id, "calico");
        assert_eq!(update_skins[0].render_mode, Some(VisitRenderDim::TwoD));
    }

    #[test]
    fn open_context_menu_live_syncs_on_remote_prop_tray_actions_and_panel_commands() {
        use kurocat_core::ContextMenuSection;
        use kurocat_visit::VisitWireProp;

        let mut core = DaemonCore::new(
            ProfileSettings::default(),
            "KC-7K9M3P2".to_string(),
            InputAccessStatus::Active {
                keyboards: 1,
                pointers: 1,
            },
        );
        let room = VisitRoomInfo {
            room_id: "room-live-menu".to_string(),
            role: VisitRoomRole::Host,
            mode: VisitHubMode::Desk,
            peer: VisitPeerProfile {
                uid: "KC-5N8Q2M4".to_string(),
                nick: "麻薯".to_string(),
                breed: "ragdoll".to_string(),
            },
            matched: false,
            anonymous: false,
            free_chat_unlocked: true,
            match_vibe: "any".to_string(),
            auto_start_vibe: None,
            suggested_vibe: None,
            suggested_by: None,
        };
        let _ = core.on_visit_event(VisitEvent::RoomJoined {
            room,
            peer_appearance: None,
        });

        let extract_updated_menu = |effects: &[DaemonEffect]| -> Option<ContextMenuState> {
            effects.iter().find_map(|fx| match fx {
                DaemonEffect::Shell(cmd) => match cmd.as_ref() {
                    ShellCommand::UpdateContextMenu { menu } => Some((**menu).clone()),
                    _ => None,
                },
                _ => None,
            })
        };

        // 1. Open Main context menu (expand Breed) -> TrayAction & PanelCommand immediately push UpdateContextMenu
        let _ = core.on_wayland_event(WaylandEvent::ContextMenuRequested {
            surface: SurfaceId::Main,
            x: 100.0,
            y: 120.0,
            serial: 77,
        });
        {
            let snap = core.snapshot();
            let (_, menu) = core.active_context_menu.as_mut().unwrap();
            menu.toggle_section(ContextMenuSection::Breed, &snap);
        }

        let tray_fx = core.on_tray_action(TrayAction::SetBreed("calico"));
        let updated_main =
            extract_updated_menu(&tray_fx).expect("TrayAction::SetBreed must sync open Main menu");
        assert!(updated_main.entries().iter().any(|e| {
            e.as_item().is_some_and(|item| {
                item.action == ContextMenuAction::SetBreed("calico".to_string())
                    && item.checked == Some(true)
            })
        }));

        let mute_fx = core.on_tray_action(TrayAction::ToggleMuted);
        let muted_main = extract_updated_menu(&mute_fx)
            .expect("TrayAction::ToggleMuted must sync open Main menu");
        assert!(muted_main.entries().iter().any(|e| {
            e.as_item().is_some_and(|item| {
                matches!(item.action, ContextMenuAction::SetSoundMuted(false))
                    && item.checked == Some(true)
            })
        }));

        let mode_fx = core.on_panel_command(PanelCommand::SetRenderMode {
            mode: RenderMode::ThreeD,
        });
        let mode_main = extract_updated_menu(&mode_fx)
            .expect("PanelCommand::SetRenderMode must sync open Main menu");
        assert!(mode_main.entries().iter().any(|e| e
            .as_item()
            .is_some_and(|item| item.badge.as_deref() == Some("3D"))));

        // 2. Open Guest context menu (expand CompanionProp) -> VisitEvent::RemoteProp & PanelCommand::VisitSetDockMode sync immediately
        let _ = core.on_wayland_event(WaylandEvent::ContextMenuRequested {
            surface: SurfaceId::VisitGuest,
            x: 90.0,
            y: 110.0,
            serial: 88,
        });
        {
            let snap = core.snapshot();
            let (_, menu) = core.active_context_menu.as_mut().unwrap();
            menu.toggle_section(ContextMenuSection::CompanionProp, &snap);
        }

        let remote_prop_fx = core.on_visit_event(VisitEvent::RemoteProp {
            prop: VisitWireProp::Cafe,
            detach: false,
        });
        let updated_guest = extract_updated_menu(&remote_prop_fx)
            .expect("VisitEvent::RemoteProp must sync open Guest menu");
        assert!(updated_guest.entries().iter().any(|e| {
            e.as_item().is_some_and(|item| {
                item.action == ContextMenuAction::SetCompanionProp(CompanionProp::Cafe)
                    && item.checked == Some(true)
            })
        }));

        {
            let snap = core.snapshot();
            let (_, menu) = core.active_context_menu.as_mut().unwrap();
            menu.toggle_section(ContextMenuSection::DockMode, &snap);
        }
        let dock_fx = core.on_panel_command(PanelCommand::VisitSetDockMode {
            mode: GuestDockMode::CoType,
        });
        let dock_guest = extract_updated_menu(&dock_fx)
            .expect("PanelCommand::VisitSetDockMode must sync open Guest menu");
        assert!(dock_guest.entries().iter().any(|e| {
            e.as_item().is_some_and(|item| {
                item.action == ContextMenuAction::SetDockMode(GuestDockMode::CoType)
                    && item.checked == Some(true)
            })
        }));
    }

    #[test]
    fn continuous_slider_and_resize_commands_debounce_disk_writes_and_flush_on_release_timeout_and_shutdown(
    ) {
        use kurocat_core::wardrobe::WardrobeTransform;

        let mut core = sample_core_with_extra();
        let _ = core.on_panel_command(PanelCommand::EquipWardrobeSlot {
            slot: WardrobeSlot::HeadTop,
            item_id: Some("witch-hat".to_string()),
        });

        let mut debouncer = PersistDebouncer::new();
        let t0 = Instant::now();
        let mut settings_saves = 0usize;
        let mut wardrobe_saves = 0usize;

        let apply_batch = |effects: &[DaemonEffect],
                           debouncer: &mut PersistDebouncer,
                           now: Instant,
                           s_saves: &mut usize,
                           w_saves: &mut usize| {
            let (mut ns, mut nw) = debouncer.flush_due(now);
            let mut ns_deb = false;
            let mut nw_deb = false;
            let mut flush = false;
            for fx in effects {
                match fx {
                    DaemonEffect::SaveSettings => ns = true,
                    DaemonEffect::SaveSettingsDebounced => ns_deb = true,
                    DaemonEffect::SaveWardrobe => nw = true,
                    DaemonEffect::SaveWardrobeDebounced => nw_deb = true,
                    DaemonEffect::FlushPendingSaves | DaemonEffect::Shutdown => flush = true,
                    _ => {}
                }
            }
            if ns_deb {
                debouncer.schedule_settings(now);
            }
            if nw_deb {
                debouncer.schedule_wardrobe(now);
            }
            if flush {
                let (fs, fw) = debouncer.flush_all();
                ns |= fs;
                nw |= fw;
            }
            if ns {
                debouncer.cancel_settings();
                *s_saves += 1;
            }
            if nw {
                debouncer.cancel_wardrobe();
                *w_saves += 1;
            }
        };

        // 1. Rapid 30-step burst (8ms spacing = 232ms) of Scale + Opacity + Volume + Resize + WardrobeTransform:
        //    ZERO synchronous disk writes during the entire burst, while live Shell/Audio updates fire immediately!
        for step in 0..30 {
            let now = t0 + Duration::from_millis(step * 8);
            let scale = 0.60 + (step as f64) * 0.02;
            let fx_scale = core.on_panel_command(PanelCommand::SetScale { scale });
            assert!(fx_scale.contains(&DaemonEffect::SaveSettingsDebounced));
            assert!(!fx_scale.contains(&DaemonEffect::SaveSettings));
            assert!(
                fx_scale.iter().any(|e| matches!(e, DaemonEffect::Shell(_))),
                "live pet visual update must remain 0ms immediate during debounced slider drag"
            );

            let fx_vol = core.on_panel_command(PanelCommand::SetSoundConfig {
                sound_enabled: true,
                typing_sound_enabled: true,
                idle_purr_enabled: false,
                sound_muted: false,
                sound_volume: 0.20 + (step as f64) * 0.02,
            });
            assert!(fx_vol.contains(&DaemonEffect::SaveSettingsDebounced));
            assert!(!fx_vol.contains(&DaemonEffect::SaveSettings));

            let fx_resize = core.on_panel_message(PanelToDaemon::PanelResized {
                width: 400.0 + (step as f64) * 4.0,
                height: 600.0 + (step as f64) * 4.0,
            });
            assert!(fx_resize.contains(&DaemonEffect::SaveSettingsDebounced));

            let fx_tf = core.on_panel_command(PanelCommand::SetWardrobeTransform {
                slot: WardrobeSlot::HeadTop,
                transform: WardrobeTransform::new(0.01 * (step as f32 + 1.0), 0.0, 1.0),
            });
            assert!(fx_tf.contains(&DaemonEffect::SaveWardrobeDebounced));

            let mut all = Vec::new();
            all.extend(fx_scale);
            all.extend(fx_vol);
            all.extend(fx_resize);
            all.extend(fx_tf);
            apply_batch(
                &all,
                &mut debouncer,
                now,
                &mut settings_saves,
                &mut wardrobe_saves,
            );
        }

        assert_eq!(
            settings_saves, 0,
            "expected 0 synchronous settings saves during burst"
        );
        assert_eq!(
            wardrobe_saves, 0,
            "expected 0 synchronous wardrobe saves during burst"
        );
        assert!(debouncer.has_pending());

        // Verify clamp_poll_timeout_for_debouncer wakes even a 2s idle/0-FPS poll within <=250ms
        let t_last = t0 + Duration::from_millis(29 * 8);
        let poll = clamp_poll_timeout_for_debouncer(
            Some(Duration::from_secs(2)),
            &debouncer,
            t_last + Duration::from_millis(50),
        );
        assert_eq!(poll, Some(Duration::from_millis(200)));

        // 2. Slider `.on_release()` sends `FlushPendingSaves` -> flushes both dirty files immediately!
        let flush_fx = core.on_panel_message(PanelToDaemon::FlushPendingSaves);
        assert_eq!(flush_fx, vec![DaemonEffect::FlushPendingSaves]);
        apply_batch(
            &flush_fx,
            &mut debouncer,
            t_last + Duration::from_millis(10),
            &mut settings_saves,
            &mut wardrobe_saves,
        );
        assert_eq!(settings_saves, 1);
        assert_eq!(wardrobe_saves, 1);
        assert!(!debouncer.has_pending());

        // 3. Window resize without explicit release flushes automatically after 250ms quiet window
        let t_resize = t_last + Duration::from_millis(100);
        let fx_r2 = core.on_panel_message(PanelToDaemon::PanelResized {
            width: 560.0,
            height: 760.0,
        });
        apply_batch(
            &fx_r2,
            &mut debouncer,
            t_resize,
            &mut settings_saves,
            &mut wardrobe_saves,
        );
        assert_eq!(settings_saves, 1);
        // Before 250ms -> still 1
        apply_batch(
            &[],
            &mut debouncer,
            t_resize + Duration::from_millis(240),
            &mut settings_saves,
            &mut wardrobe_saves,
        );
        assert_eq!(settings_saves, 1);
        // At 250ms -> flushes to 2
        apply_batch(
            &[],
            &mut debouncer,
            t_resize + PERSIST_DEBOUNCE_WINDOW,
            &mut settings_saves,
            &mut wardrobe_saves,
        );
        assert_eq!(settings_saves, 2);
        assert!(!debouncer.has_pending());

        // 4. Discrete pin toggle & sound mute toggle remain immediate (`SaveSettings`), and daemon
        //    shutdown flushes any pending debounced mutation immediately before exit!
        let pin_fx = core.on_panel_message(PanelToDaemon::SetPinned(true));
        assert!(pin_fx.contains(&DaemonEffect::SaveSettings));

        let t_pre_quit = t_resize + Duration::from_millis(400);
        let fx_op = core.on_panel_command(PanelCommand::SetOpacity { opacity: 0.72 });
        apply_batch(
            &fx_op,
            &mut debouncer,
            t_pre_quit,
            &mut settings_saves,
            &mut wardrobe_saves,
        );
        assert_eq!(settings_saves, 2);
        assert!(debouncer.has_pending());

        let quit_fx = core.on_panel_command(PanelCommand::QuitDaemon);
        apply_batch(
            &quit_fx,
            &mut debouncer,
            t_pre_quit + Duration::from_millis(5),
            &mut settings_saves,
            &mut wardrobe_saves,
        );
        assert_eq!(
            settings_saves, 3,
            "daemon shutdown must flush pending saves immediately"
        );
        assert!(!debouncer.has_pending());
    }
}
