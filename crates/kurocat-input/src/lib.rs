//! Linux `evdev` + `xkbcommon` global keyboard, mouse, and hotkey listener.
//!
//! Honors system and compositor XKB options (such as `ctrl:nocaps`) when translating
//! raw `evdev` keycodes into canonical KuroCat key events and global hotkey triggers,
//! while opening `/dev/input/event*` strictly read-only without grabbing devices (ADR 0005).

pub mod evdev_listener;
pub mod events;
pub mod hotkey;
pub mod xkb;

pub use evdev_listener::{
    classify_device, scan_default_input_dir, scan_input_dir, spawn_evdev_listener,
    spawn_evdev_listener_with_callback, DeviceCapabilities, EvdevListenerConfig,
    EvdevListenerHandle, StartedEvdevListener, DEFAULT_HOTPLUG_RESCAN_INTERVAL, DEFAULT_INPUT_DIR,
};
pub use events::{GlobalInputEvent, InputAccessStatus, MouseBtn};
pub use hotkey::{
    canonicalize_hotkey_key, ExpressionHotkeyModifiers, HotkeyChord, HotkeyMatcher,
    HotkeyParseError, ModifiersState, DEFAULT_PAUSE_HOTKEY,
};
pub use xkb::{
    classify_keysym, detect_niri_xkb_config, parse_niri_xkb_config, ClassifiedKey, TranslatedKey,
    XkbConfig, XkbError, XkbTranslator, EVDEV_XKB_OFFSET,
};
