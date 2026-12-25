//! Core pure-domain crate for `kurocat-wayland`.
//!
//! Provides lossless `Drop-In Profile` loading/saving (`~/.config/kuro-cat-pet/`),
//! built-in `[u8; 4]` RGBA breed palettes, deterministic `PetState` / `GuestPetState`
//! animation timelines, and shared IPC command/snapshot types.

pub mod animation;
pub mod breeds;
pub mod ipc;
pub mod profile;
pub mod rig;
pub mod state;

pub use animation::{ClickTarget, PawSide, PetExpression, SpeechBubble};
pub use breeds::{
    all_breeds, breed_palette, canonical_breed_id, next_breed_id, BreedPalette, BreedPattern,
    CollarColor, Rgba,
};
pub use ipc::{
    default_ipc_socket_path, ConnectedOutput, DaemonSnapshot, GrabCoordinateMode, OverlayMode,
    PanelCommand, PendingFriendRequest, VisitConnectionState, VisitFriendSummary,
    VisitSessionPhase, VisitStatusSummary,
};
pub use profile::{
    atomic_write_bytes, autostart_desktop_path_in, client_uid_path_in,
    default_autostart_desktop_path, default_profile_dir, generate_client_uid, is_valid_visit_uid,
    load_or_create_client_uid, load_or_create_client_uid_in, load_settings,
    load_settings_from_path, load_settings_or_default, load_settings_or_default_in,
    normalize_client_uid, normalize_display_id, normalize_menu_height, normalize_menu_width,
    normalize_opacity, normalize_scale, normalize_sound_volume, normalize_visit_uid,
    normalize_visit_uid_input, resolve_autostart_desktop_path_from_env, save_settings,
    save_settings_in, save_settings_to_path, settings_path_in, sync_xdg_autostart_at,
    sync_xdg_autostart_in, ProfileError, ProfileSettings, AUTOSTART_DESKTOP_FILE_NAME,
    EXTRA_KEY_AUTOSTART, EXTRA_KEY_HOVER_FADE_MODE,
};
pub use rig::{
    CatPose, CatRig, FpsPacingTier, IdleFidgetKind, MochiSilhouette, Spring1D, BODY_SLICES,
    CANONICAL_CAT_HEIGHT, CANONICAL_CAT_TOP_Y,
};
pub use state::{CompanionProp, GuestDockMode, GuestPetState, PetState};
