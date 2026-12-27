//! Core pure-domain crate for `kurocat-wayland`.
//!
//! Provides lossless `Drop-In Profile` loading/saving (`~/.config/kuro-cat-pet/`),
//! built-in `[u8; 4]` RGBA breed palettes, deterministic `PetState` / `GuestPetState`
//! animation timelines, and shared IPC command/snapshot types.

pub mod animation;
pub mod breeds;
pub mod ipc;
pub mod keyboard;
pub mod profile;
pub mod rig;
pub mod state;
pub mod wardrobe;

pub use animation::{ClickTarget, FloatingKeyBubble, PawSide, PetExpression, SpeechBubble};
pub use breeds::{
    all_breeds, breed_palette, canonical_breed_id, next_breed_id, BreedPalette, BreedPattern,
    CollarColor, Rgba,
};
pub use ipc::{
    default_ipc_socket_path, ConnectedOutput, DaemonSnapshot, GrabCoordinateMode, OverlayMode,
    PanelCommand, PendingFriendRequest, VisitConnectionState, VisitFriendSummary,
    VisitSessionPhase, VisitStatusSummary,
};
pub use keyboard::{
    is_protected_wasd_key, is_right_edge_tail_key, resolve_65_key_spec, screen_oriented_key_bounds,
    screen_oriented_key_uv, screen_paw_for_key, Key65Spec, KeyAccent, KEYBOARD_KEYS_65,
    KEY_GRID_65_ROWS, KEY_GRID_65_UNITS,
};
pub use profile::{
    atomic_write_bytes, autostart_desktop_path_in, canonical_tail_key_id, client_uid_path_in,
    default_autostart_desktop_path, default_profile_dir, generate_client_uid, is_valid_visit_uid,
    load_or_create_client_uid, load_or_create_client_uid_in, load_settings,
    load_settings_from_path, load_settings_or_default, load_settings_or_default_in,
    normalize_client_uid, normalize_display_id, normalize_menu_height, normalize_menu_width,
    normalize_niri_hide_app_ids, normalize_opacity, normalize_scale, normalize_sound_volume,
    normalize_visit_uid, normalize_visit_uid_input, parse_niri_hide_app_ids,
    resolve_autostart_desktop_path_from_env, sanitize_autostart_exec_path, sanitize_cat_name_tag,
    save_settings, save_settings_in, save_settings_to_path, settings_path_in,
    sync_xdg_autostart_at, sync_xdg_autostart_in, KeyboardOrientation, NameTagMaterial,
    ProfileError, ProfileSettings, RenderMode, TailKeyMode, AUTOSTART_DESKTOP_FILE_NAME,
    DEFAULT_TAIL_KEY_IDS, EXTRA_KEY_AUTOSTART, EXTRA_KEY_CAT_NAME_TAGS, EXTRA_KEY_COLLAR_COLOR,
    EXTRA_KEY_DESK_PERIPHERALS_HIDDEN, EXTRA_KEY_HIDE_ON_NIRI_OVERVIEW, EXTRA_KEY_HOVER_FADE_MODE,
    EXTRA_KEY_NIRI_HIDE_APP_IDS, EXTRA_KEY_TAIL_KEY_IDS, EXTRA_KEY_TAIL_KEY_MODE,
    MAX_CAT_NAME_TAG_CHARS,
};
pub use rig::{
    paw_tap_envelope, CatPose, CatRig, FpsPacingTier, IdleFidgetKind, MochiSilhouette, Spring1D,
    BODY_SLICES, CANONICAL_CAT_HEIGHT, CANONICAL_CAT_TOP_Y, KEYBOARD_PAW_HOLD_SECS,
    MOUSE_PAW_HOLD_SECS, PAW_RELEASE_LIFT_SECS, TAIL_KEY_HOLD_SECS,
};
pub use state::{CompanionProp, GuestDockMode, GuestPetState, PetState};
pub use wardrobe::{
    accessory_sidecar_path_in, builtin_accessories_for_slot, builtin_accessory_meta,
    clamp_wardrobe_offset, clamp_wardrobe_scale, is_builtin_3d_accessory_for_slot,
    load_wardrobe_state, load_wardrobe_state_from_path, load_wardrobe_state_or_default,
    normalize_hex_color, parse_hex_rgb_u8, sanitize_accessory_sidecar_id, save_wardrobe_state,
    save_wardrobe_state_to_path, wardrobe_accessories_dir, wardrobe_path_in, AccessoryLoadout,
    BuiltinAccessoryMeta, BuiltinHeadsetMeta, CommunitySlotMeta, WardrobeColorPreset,
    WardrobeImportedAccessory, WardrobeSlot, WardrobeState, WardrobeTransform,
    BUILTIN_3D_ACCESSORIES, BUILTIN_HEADSET_META, DEFAULT_PLAZA_BASE_URL, HEADSET_SLOT_KEY,
    UNTOUCHED_MINIGAME_FILES, WARDROBE_ACCESSORIES_DIR_NAME, WARDROBE_COLOR_PRESETS,
    WARDROBE_FILE_NAME, WARDROBE_OFFSET_DEFAULT, WARDROBE_OFFSET_MAX, WARDROBE_OFFSET_MIN,
    WARDROBE_SCALE_DEFAULT, WARDROBE_SCALE_MAX, WARDROBE_SCALE_MIN,
};
