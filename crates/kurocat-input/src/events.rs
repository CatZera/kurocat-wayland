//! Domain events and device access diagnostics emitted by `kurocat-input`.
//!
//! All keyboard identifiers in [`GlobalInputEvent`] represent canonical logical
//! KuroCat key IDs (such as `"a"`, `"space"`, `"enter"`, `"ctrl"`, `"shift"`)
//! produced *after* `xkbcommon` keymap translation (ADR 0005).

use std::path::Path;

/// Mouse or touchpad button identifier reported by `evdev`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MouseBtn {
    Left,
    Right,
    Middle,
    Back,
    Forward,
    Other(u16),
}

/// High-level global input or hotkey event delivered to the KuroCat state machine.
#[derive(Debug, Clone, PartialEq)]
pub enum GlobalInputEvent {
    /// Logical key press after XKB layout/option translation, paired with left/right hand classification.
    KeyDown { key_id: String, is_left_hand: bool },
    /// Logical key release matching a prior `KeyDown` `key_id`.
    KeyUp { key_id: String },
    /// Coalesced relative pointer delta for smooth cat eye and paw tracking.
    MouseMove { dx: f32, dy: f32 },
    /// Mouse or clickpad button press/release.
    MouseButton { button: MouseBtn, pressed: bool },
    /// Global pause/resume shortcut triggered (default `Alt+Shift+P`).
    PauseHotkeyTriggered,
    /// Global expression shortcut triggered (`0` = neutral/reset, `1..=6` = expressions).
    ExpressionHotkeyTriggered(u8),
}

/// Status of read-only `/dev/input/event*` global input capture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputAccessStatus {
    /// At least one keyboard or pointer device was opened read-only.
    Active { keyboards: usize, pointers: usize },
    /// Device nodes exist but could not be opened due to insufficient permissions (`EACCES`).
    PermissionDenied { hint: String },
    /// No readable keyboard or pointer `event*` devices were found.
    NoDevices,
}

impl InputAccessStatus {
    /// Returns `true` when at least one keyboard or pointer is actively monitored.
    pub fn is_active(&self) -> bool {
        matches!(self, Self::Active { .. })
    }

    /// Build a clear, actionable Linux permission hint for `/dev/input/event*` access.
    pub fn permission_denied_hint(input_dir: &Path) -> String {
        format!(
            "Cannot read {}/event* (permission denied). Grant read access by adding your user to \
             the `input` group (`sudo usermod -aG input $USER` and re-login) or applying a read \
             ACL (`sudo setfacl -m u:$USER:r {}/event*`). kurocat-wayland will continue running \
             without global key/mouse animations.",
            input_dir.display(),
            input_dir.display(),
        )
    }
}
