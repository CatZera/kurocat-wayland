//! `Drop-In Profile` loader, saver, clamping helpers, and `.client-uid` management.
//!
//! Reads and writes `~/.config/kuro-cat-pet/settings.json` and `.client-uid` in place
//! using `#[serde(flatten)]` so every unknown or Phase 2 field survives round-trip
//! losslessly (ADR 0002). Phase 2 files (`wardrobe.json`, `fishing.json`,
//! `aquarium.json`, `knitting.json`, `companion_memory.json`) are never read,
//! modified, or deleted.

use std::collections::hash_map::RandomState;
use std::fs;
use std::hash::{BuildHasher, Hasher};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::breeds::{canonical_breed_id, CollarColor, DEFAULT_BREED_ID};

pub const SETTINGS_FILE_NAME: &str = "settings.json";
pub const CLIENT_UID_FILE_NAME: &str = ".client-uid";
pub const EXTRA_KEY_DESK_PERIPHERALS_HIDDEN: &str = "deskPeripheralsHidden";
pub const EXTRA_KEY_COLLAR_COLOR: &str = "collarColor";
pub const EXTRA_KEY_CAT_NAME_TAGS: &str = "catNameTags";
pub const MAX_CAT_NAME_TAG_CHARS: usize = 16;

/// Official `settings.json` extra key controlling tail-key typing participation (`"smart" | "edge" | "custom" | "off"`).
pub const EXTRA_KEY_TAIL_KEY_MODE: &str = "tailKeyMode";

/// Official `settings.json` extra key listing custom tail-key identifiers (`Vec<String>`).
pub const EXTRA_KEY_TAIL_KEY_IDS: &str = "tailKeyIds";

/// Default official `tailKeyIds` list when `tailKeyMode == "custom"` and `tailKeyIds` is unset.
pub const DEFAULT_TAIL_KEY_IDS: &[&str] = &["enter", "space", "backspace", "esc"];

/// Desktop pet renderer backend mode (`"2d"` CPU `tiny-skia` by default, `"3d"` EGL/GLES 3.0).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum RenderMode {
    #[default]
    #[serde(rename = "2d")]
    TwoD,
    #[serde(rename = "3d")]
    ThreeD,
}

impl RenderMode {
    pub const ALL: [Self; 2] = [Self::TwoD, Self::ThreeD];

    /// Parse an official `renderMode` wire/config string (case-insensitive `"3d"` -> [`Self::ThreeD`], else [`Self::TwoD`]).
    pub fn from_wire_str(raw: &str) -> Self {
        if raw.trim().eq_ignore_ascii_case("3d") {
            Self::ThreeD
        } else {
            Self::TwoD
        }
    }

    /// Official wire / `settings.json` string identifier (`"2d" | "3d"`).
    pub const fn as_wire_str(&self) -> &'static str {
        match self {
            Self::TwoD => "2d",
            Self::ThreeD => "3d",
        }
    }
}

/// Desk keyboard & peripheral orientation (`"cat"` facing the cat by default, `"viewer"` facing the screen).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum KeyboardOrientation {
    #[default]
    Cat,
    Viewer,
}

impl KeyboardOrientation {
    pub const ALL: [Self; 2] = [Self::Cat, Self::Viewer];

    /// Parse an official `keyboardOrientation` wire/config string (defaulting to [`Self::Cat`]).
    pub fn from_wire_str(raw: &str) -> Self {
        if raw.trim().eq_ignore_ascii_case("viewer") {
            Self::Viewer
        } else {
            Self::Cat
        }
    }

    /// Official wire / `settings.json` string identifier (`"cat" | "viewer"`).
    pub const fn as_wire_str(self) -> &'static str {
        match self {
            Self::Cat => "cat",
            Self::Viewer => "viewer",
        }
    }
}

/// Official `tailKeyMode` controlling 3rd-hand tail keyboard participation (`"smart" | "edge" | "custom" | "off"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum TailKeyMode {
    #[default]
    Smart,
    Edge,
    Custom,
    Off,
}

impl TailKeyMode {
    pub const ALL: [Self; 4] = [Self::Smart, Self::Edge, Self::Custom, Self::Off];
    pub const PANEL_MODES: [Self; 3] = [Self::Smart, Self::Edge, Self::Off];

    /// Parse an official `tailKeyMode` wire/config string (defaulting to [`Self::Smart`]).
    pub fn from_wire_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "edge" => Self::Edge,
            "custom" => Self::Custom,
            "off" => Self::Off,
            _ => Self::Smart,
        }
    }

    /// Official wire / `settings.json` string identifier (`"smart" | "edge" | "custom" | "off"`).
    pub const fn as_wire_str(self) -> &'static str {
        match self {
            Self::Smart => "smart",
            Self::Edge => "edge",
            Self::Custom => "custom",
            Self::Off => "off",
        }
    }
}

/// Official metallic / enamel material for the collar-hung fish name tag (`catNameTags.<breed>.material`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum NameTagMaterial {
    #[default]
    Silver,
    Gold,
    Rose,
    Cobalt,
    Obsidian,
    Cream,
    Crimson,
}

impl NameTagMaterial {
    /// Parse an official `catNameTags.<breed>.material` string (defaulting to [`Self::Silver`]).
    pub fn from_wire_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "gold" => Self::Gold,
            "rose" => Self::Rose,
            "cobalt" => Self::Cobalt,
            "obsidian" => Self::Obsidian,
            "cream" => Self::Cream,
            "crimson" => Self::Crimson,
            _ => Self::Silver,
        }
    }

    /// Official wire / `settings.json` string identifier.
    pub const fn as_wire_str(self) -> &'static str {
        match self {
            Self::Silver => "silver",
            Self::Gold => "gold",
            Self::Rose => "rose",
            Self::Cobalt => "cobalt",
            Self::Obsidian => "obsidian",
            Self::Cream => "cream",
            Self::Crimson => "crimson",
        }
    }
}

/// Canonicalize an XKB / DOM / `tailKeyIds` key identifier so aliases such as `"bs"` / `"Backspace"`,
/// `"Return"` / `"enter"`, `"Escape"` / `"esc"`, and `"KeyW"` / `"w"` match uniformly.
pub fn canonical_tail_key_id(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed == " " {
        return "space".to_string();
    }
    let lower = trimmed.to_ascii_lowercase();
    let stripped = lower
        .strip_prefix("key")
        .filter(|rest| !rest.is_empty())
        .or_else(|| lower.strip_prefix("digit").filter(|rest| !rest.is_empty()))
        .unwrap_or(lower.as_str());

    match stripped {
        "bs" | "backspace" => "backspace".to_string(),
        "return" | "enter" | "np_ent" | "kp_enter" => "enter".to_string(),
        "escape" | "esc" => "esc".to_string(),
        "space" | "spacebar" => "space".to_string(),
        "capslock" | "caps_lock" | "caps" => "caps".to_string(),
        "shiftleft" | "shift_l" | "lshift" => "lshift".to_string(),
        "shiftright" | "shift_r" | "rshift" => "rshift".to_string(),
        "controlleft" | "control_l" | "lctrl" => "lctrl".to_string(),
        "controlright" | "control_r" | "rctrl" => "rctrl".to_string(),
        "altleft" | "alt_l" | "lalt" => "lalt".to_string(),
        "altright" | "alt_r" | "ralt" => "ralt".to_string(),
        "superleft" | "super_l" | "lwin" | "meta_l" => "lwin".to_string(),
        "superright" | "super_r" | "rwin" | "meta_r" => "rwin".to_string(),
        "del" | "delete" => "delete".to_string(),
        "ins" | "insert" => "ins".to_string(),
        "pgup" | "pageup" | "page_up" | "prior" => "pageup".to_string(),
        "pgdn" | "pagedown" | "page_down" | "next" => "pagedown".to_string(),
        "arrowup" | "up" => "up".to_string(),
        "arrowdown" | "down" => "down".to_string(),
        "arrowleft" | "left" => "left".to_string(),
        "arrowright" | "right" => "right".to_string(),
        "bracketleft" | "[" => "lb".to_string(),
        "bracketright" | "]" => "rb".to_string(),
        "backslash" | "\\" => "bslash".to_string(),
        "semicolon" | ";" => "semi".to_string(),
        "apostrophe" | "quote" | "'" => "quote".to_string(),
        "period" | "." => "dot".to_string(),
        "comma" | "," => "comma".to_string(),
        "minus" | "-" => "minus".to_string(),
        "equal" | "=" => "equal".to_string(),
        other => other.to_string(),
    }
}

/// Local-only `ProfileSettings.extra` key toggling 0-FPS hide when Niri Overview opens (default `true`).
pub const EXTRA_KEY_HIDE_ON_NIRI_OVERVIEW: &str = "hideOnNiriOverview";

/// Local-only `ProfileSettings.extra` key listing case-insensitive Wayland `app_id`s that hide the pet on Niri.
pub const EXTRA_KEY_NIRI_HIDE_APP_IDS: &str = "niriHideAppIds";

/// Official `settings.json` extra key controlling hover-fade dimming (`"off"` / `"on"`).
pub const EXTRA_KEY_HOVER_FADE_MODE: &str = "hoverFadeMode";

/// Official `settings.json` extra key controlling login autostart (`bool`).
pub const EXTRA_KEY_AUTOSTART: &str = "autostart";

/// Local/shared `settings.json` extra key toggling volumetric 3D plush fur shells (`PlushShells`, default `true`).
pub const EXTRA_KEY_PLUSH_FUR_3D: &str = "plushFur3d";

/// Standard XDG autostart desktop entry filename inside `<XDG_CONFIG_HOME or ~/.config>/autostart/`.
pub const AUTOSTART_DESKTOP_FILE_NAME: &str = "org.kurocat.wayland.desktop";

/// Pre-`v0.3.0` XDG autostart filename shared with official KuroCat; removed during autostart
/// sync **only** when its `[Desktop Entry]` `Exec=` command targets `kurocat-wayland`.
pub const LEGACY_AUTOSTART_DESKTOP_FILE_NAME: &str = "com.kurocat.pet.desktop";

/// Phase 2 profile files that Phase 1 must never read, modify, or delete (ADR 0002).
pub const UNTOUCHED_PHASE2_FILES: &[&str] = &[
    "wardrobe.json",
    "fishing.json",
    "aquarium.json",
    "knitting.json",
    "companion_memory.json",
];

pub const SCALE_MIN: f64 = 0.2;
pub const SCALE_MAX: f64 = 2.5;
pub const SCALE_DEFAULT: f64 = 1.0;

pub const OPACITY_MIN: f64 = 0.2;
pub const OPACITY_MAX: f64 = 1.0;
pub const OPACITY_DEFAULT: f64 = 1.0;

pub const SOUND_VOLUME_MIN: f64 = 0.0;
pub const SOUND_VOLUME_MAX: f64 = 1.0;
pub const SOUND_VOLUME_DEFAULT: f64 = 1.0;

pub const MENU_WIDTH_MIN: f64 = 260.0;
pub const MENU_WIDTH_MAX: f64 = 720.0;

pub const MENU_HEIGHT_MIN: f64 = 360.0;
pub const MENU_HEIGHT_MAX: f64 = 1100.0;

/// Official KuroCat unambiguous 31-character Visit UID alphabet (excludes `0/O/1/I/L`).
const VISIT_UID_ALPHABET: &[u8] = b"23456789ABCDEFGHJKMNPQRSTUVWXYZ";
const VISIT_UID_DIGITS: &[u8] = b"23456789";
const VISIT_UID_LETTERS: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ";

#[derive(Debug, Error)]
pub enum ProfileError {
    #[error("I/O error accessing {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("JSON serialization error for {path}: {source}")]
    Json {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
}

fn default_true() -> bool {
    true
}

fn default_scale() -> f64 {
    SCALE_DEFAULT
}

fn default_opacity() -> f64 {
    OPACITY_DEFAULT
}

fn default_sound_volume() -> f64 {
    SOUND_VOLUME_DEFAULT
}

fn default_pause_hotkey() -> String {
    "Alt+Shift+P".to_string()
}

fn default_cat_breed() -> String {
    DEFAULT_BREED_ID.to_string()
}

fn default_keyboard_layout() -> String {
    "65".to_string()
}

fn default_keyboard_orientation() -> String {
    "cat".to_string()
}

fn default_render_mode() -> String {
    "2d".to_string()
}

fn default_companion_mode() -> String {
    "clingy".to_string()
}

fn default_companion_bubble_style() -> String {
    "text".to_string()
}

/// Clamp `scale` to `0.2..=2.5` (non-finite values fall back to `1.0`).
pub fn normalize_scale(raw: f64) -> f64 {
    if !raw.is_finite() {
        SCALE_DEFAULT
    } else {
        raw.clamp(SCALE_MIN, SCALE_MAX)
    }
}

/// Normalize legacy `10.0..=100.0` percentage values (`raw / 100.0`) and clamp `opacity`
/// to `0.2..=1.0` (non-finite values fall back to `1.0`).
pub fn normalize_opacity(raw: f64) -> f64 {
    if !raw.is_finite() {
        return OPACITY_DEFAULT;
    }
    let normalized = if (10.0..=100.0).contains(&raw) {
        raw / 100.0
    } else {
        raw
    };
    normalized.clamp(OPACITY_MIN, OPACITY_MAX)
}

/// Normalize legacy `10.0..=100.0` percentage values (`raw / 100.0`) and clamp `sound_volume`
/// to `0.0..=1.0` (non-finite values fall back to `1.0`).
pub fn normalize_sound_volume(raw: f64) -> f64 {
    if !raw.is_finite() {
        return SOUND_VOLUME_DEFAULT;
    }
    let normalized = if (10.0..=100.0).contains(&raw) {
        raw / 100.0
    } else {
        raw
    };
    normalized.clamp(SOUND_VOLUME_MIN, SOUND_VOLUME_MAX)
}

/// Clamp optional `menu_width` to `260.0..=720.0` (non-finite values map to `None`).
pub fn normalize_menu_width(raw: Option<f64>) -> Option<f64> {
    raw.filter(|v| v.is_finite())
        .map(|v| v.clamp(MENU_WIDTH_MIN, MENU_WIDTH_MAX))
}

/// Clamp optional `menu_height` to `360.0..=1100.0` (non-finite values map to `None`).
pub fn normalize_menu_height(raw: Option<f64>) -> Option<f64> {
    raw.filter(|v| v.is_finite())
        .map(|v| v.clamp(MENU_HEIGHT_MIN, MENU_HEIGHT_MAX))
}

/// Normalize optional `Output Affinity` monitor connector name (`displayId`),
/// trimming whitespace and mapping blank strings to `None` (`Auto`).
pub fn normalize_display_id(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

/// Normalize an iterator of Niri auto-hide `app_id` entries: splits embedded commas/newlines,
/// trims whitespace, drops empty items, and deduplicates case-insensitively while preserving display casing.
pub fn normalize_niri_hide_app_ids<I, S>(items: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut out: Vec<String> = Vec::new();
    for item in items {
        for part in item.as_ref().split([',', '\n', '\r']) {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                continue;
            }
            if !out
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(trimmed))
            {
                out.push(trimmed.to_string());
            }
        }
    }
    out
}

/// Parse a comma- or newline-separated user input string into normalized `niriHideAppIds`.
pub fn parse_niri_hide_app_ids(raw: &str) -> Vec<String> {
    normalize_niri_hide_app_ids(std::iter::once(raw))
}

/// Sanitize a per-breed `catNameTags.<breed>.name` string (collapsing whitespace and capping length).
pub fn sanitize_cat_name_tag(raw: &str) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(MAX_CAT_NAME_TAG_CHARS).collect()
}

/// Lossless `Drop-In Profile` representation of `~/.config/kuro-cat-pet/settings.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileSettings {
    #[serde(default)]
    pub x: Option<i32>,
    #[serde(default)]
    pub y: Option<i32>,
    /// Optional persistent Wayland output connector binding (`None` = auto-follow focused output).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_id: Option<String>,
    #[serde(default = "default_scale")]
    pub scale: f64,
    #[serde(default = "default_opacity")]
    pub opacity: f64,
    #[serde(default = "default_true")]
    pub always_on_top: bool,
    #[serde(default)]
    pub yield_on_fullscreen: bool,
    #[serde(default)]
    pub click_through_locked: bool,
    #[serde(default = "default_true")]
    pub show_key_bubbles: bool,
    #[serde(default = "default_true")]
    pub sound_enabled: bool,
    #[serde(default)]
    pub idle_purr_enabled: bool,
    #[serde(default)]
    pub typing_sound_enabled: bool,
    #[serde(default = "default_sound_volume")]
    pub sound_volume: f64,
    #[serde(default)]
    pub sound_muted: bool,
    #[serde(default = "default_true")]
    pub expression_hotkeys: bool,
    #[serde(default = "default_pause_hotkey")]
    pub pause_hotkey: String,
    #[serde(default = "default_cat_breed")]
    pub cat_breed: String,
    #[serde(default = "default_keyboard_layout")]
    pub keyboard_layout: String,
    #[serde(default)]
    pub trackpad_enabled: bool,
    #[serde(default)]
    pub white_keyboard: bool,
    #[serde(default = "default_keyboard_orientation")]
    pub keyboard_orientation: String,
    #[serde(default = "default_render_mode")]
    pub render_mode: String,
    #[serde(default = "default_true")]
    pub privacy_password_guard: bool,
    #[serde(default = "default_companion_mode")]
    pub companion_mode: String,
    #[serde(default = "default_companion_bubble_style")]
    pub companion_bubble_style: String,
    #[serde(default = "default_true")]
    pub companion_night_lamp: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub menu_width: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub menu_height: Option<f64>,
    #[serde(default)]
    pub menu_pinned: bool,
    /// Local-only toggle for `Guest Typing Feedback` on a visiting friend's `Overlay Surface`.
    #[serde(default = "default_true")]
    pub visit_guest_show_typing: bool,

    /// Preserves every unknown / Phase 2 setting losslessly across load/save cycles (ADR 0002).
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl Default for ProfileSettings {
    fn default() -> Self {
        Self {
            x: None,
            y: None,
            display_id: None,
            scale: default_scale(),
            opacity: default_opacity(),
            always_on_top: true,
            yield_on_fullscreen: false,
            click_through_locked: false,
            show_key_bubbles: true,
            sound_enabled: true,
            idle_purr_enabled: false,
            typing_sound_enabled: false,
            sound_volume: default_sound_volume(),
            sound_muted: false,
            expression_hotkeys: true,
            pause_hotkey: default_pause_hotkey(),
            cat_breed: default_cat_breed(),
            keyboard_layout: default_keyboard_layout(),
            trackpad_enabled: false,
            white_keyboard: false,
            keyboard_orientation: default_keyboard_orientation(),
            render_mode: default_render_mode(),
            privacy_password_guard: true,
            companion_mode: default_companion_mode(),
            companion_bubble_style: default_companion_bubble_style(),
            companion_night_lamp: true,
            menu_width: None,
            menu_height: None,
            menu_pinned: false,
            visit_guest_show_typing: true,
            extra: serde_json::Map::new(),
        }
    }
}

impl ProfileSettings {
    /// Clamp numeric settings to valid bounds and repair empty strings in place
    /// without altering unknown `extra` fields or valid Phase 2 breed IDs.
    pub fn normalize(&mut self) {
        self.display_id = normalize_display_id(self.display_id.as_deref());
        self.scale = normalize_scale(self.scale);
        self.opacity = normalize_opacity(self.opacity);
        self.sound_volume = normalize_sound_volume(self.sound_volume);
        self.menu_width = normalize_menu_width(self.menu_width);
        self.menu_height = normalize_menu_height(self.menu_height);

        self.cat_breed = self.cat_breed.trim().to_string();
        if self.cat_breed.is_empty() {
            self.cat_breed = default_cat_breed();
        }
        self.keyboard_layout = self.keyboard_layout.trim().to_string();
        if self.keyboard_layout.is_empty() {
            self.keyboard_layout = default_keyboard_layout();
        }
        self.keyboard_orientation = self.keyboard_orientation.trim().to_string();
        if self.keyboard_orientation.is_empty() {
            self.keyboard_orientation = default_keyboard_orientation();
        }
        self.render_mode = self.render_mode.trim().to_string();
        if self.render_mode.is_empty() {
            self.render_mode = default_render_mode();
        }
        self.companion_mode = self.companion_mode.trim().to_string();
        if self.companion_mode.is_empty() {
            self.companion_mode = default_companion_mode();
        }
        self.companion_bubble_style = self.companion_bubble_style.trim().to_string();
        if self.companion_bubble_style.is_empty() {
            self.companion_bubble_style = default_companion_bubble_style();
        }
        self.pause_hotkey = self.pause_hotkey.trim().to_string();
    }

    /// Consumes and returns a normalized `ProfileSettings`.
    pub fn normalized(mut self) -> Self {
        self.normalize();
        self
    }

    /// Returns whether Niri `Compositor Awareness` should unmap the `Overlay Surface` while
    /// Niri Overview is open (`settings.json` `extra["hideOnNiriOverview"]`, default `true`).
    pub fn hide_on_niri_overview(&self) -> bool {
        self.extra
            .get(EXTRA_KEY_HIDE_ON_NIRI_OVERVIEW)
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true)
    }

    /// Persist `hideOnNiriOverview` inside `ProfileSettings.extra` losslessly.
    pub fn set_hide_on_niri_overview(&mut self, enabled: bool) {
        self.extra.insert(
            EXTRA_KEY_HIDE_ON_NIRI_OVERVIEW.to_string(),
            serde_json::Value::Bool(enabled),
        );
    }

    /// Return the normalized local `niriHideAppIds` list from `ProfileSettings.extra` (default empty).
    pub fn niri_hide_app_ids(&self) -> Vec<String> {
        match self.extra.get(EXTRA_KEY_NIRI_HIDE_APP_IDS) {
            Some(serde_json::Value::Array(items)) => {
                normalize_niri_hide_app_ids(items.iter().filter_map(serde_json::Value::as_str))
            }
            Some(serde_json::Value::String(raw)) => parse_niri_hide_app_ids(raw),
            _ => Vec::new(),
        }
    }

    /// Persist normalized `niriHideAppIds` inside `ProfileSettings.extra` losslessly.
    pub fn set_niri_hide_app_ids(&mut self, app_ids: Vec<String>) {
        let normalized = normalize_niri_hide_app_ids(app_ids);
        self.extra.insert(
            EXTRA_KEY_NIRI_HIDE_APP_IDS.to_string(),
            serde_json::Value::Array(
                normalized
                    .into_iter()
                    .map(serde_json::Value::String)
                    .collect(),
            ),
        );
    }

    /// Returns `true` when `app_id` case-insensitively matches any configured entry in `niriHideAppIds`.
    pub fn matches_niri_hide_app_id(&self, app_id: &str) -> bool {
        let target = app_id.trim();
        if target.is_empty() {
            return false;
        }
        match self.extra.get(EXTRA_KEY_NIRI_HIDE_APP_IDS) {
            Some(serde_json::Value::Array(items)) => items
                .iter()
                .filter_map(serde_json::Value::as_str)
                .flat_map(|s| s.split([',', '\n', '\r']))
                .map(str::trim)
                .any(|entry| !entry.is_empty() && entry.eq_ignore_ascii_case(target)),
            Some(serde_json::Value::String(raw)) => raw
                .split([',', '\n', '\r'])
                .map(str::trim)
                .any(|entry| !entry.is_empty() && entry.eq_ignore_ascii_case(target)),
            _ => false,
        }
    }

    /// Returns `true` when peripheral-free `pure` desk mode (`deskPeripheralsHidden`) is enabled.
    pub fn desk_peripherals_hidden(&self) -> bool {
        self.extra
            .get(EXTRA_KEY_DESK_PERIPHERALS_HIDDEN)
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    }

    /// Persist peripheral-free `pure` desk mode (`deskPeripheralsHidden`) into `self.extra`.
    pub fn set_desk_peripherals_hidden(&mut self, hidden: bool) {
        self.extra.insert(
            EXTRA_KEY_DESK_PERIPHERALS_HIDDEN.to_string(),
            serde_json::Value::Bool(hidden),
        );
    }

    /// Read configured `collarColor` from `self.extra` (defaulting to [`CollarColor::None`]).
    pub fn collar_color(&self) -> CollarColor {
        self.extra
            .get(EXTRA_KEY_COLLAR_COLOR)
            .and_then(serde_json::Value::as_str)
            .map(CollarColor::from_wire_str)
            .unwrap_or(CollarColor::None)
    }

    /// Persist `collarColor` (`"none" | "red" | "blue" | "pink" | "green"`) into `self.extra`.
    pub fn set_collar_color(&mut self, color: CollarColor) {
        self.extra.insert(
            EXTRA_KEY_COLLAR_COLOR.to_string(),
            serde_json::Value::String(color.as_wire_str().to_string()),
        );
    }

    /// Read the raw configured `catNameTags.<breed>.name` string from `self.extra`
    /// (regardless of whether `hidden` is set).
    pub fn cat_name_tag_name(&self, breed_id: &str) -> String {
        let Some(tags) = self
            .extra
            .get(EXTRA_KEY_CAT_NAME_TAGS)
            .and_then(serde_json::Value::as_object)
        else {
            return String::new();
        };
        let raw_breed = breed_id.trim();
        let canonical = canonical_breed_id(raw_breed);
        let Some(entry) = tags
            .get(raw_breed)
            .or_else(|| tags.get(canonical))
            .and_then(serde_json::Value::as_object)
        else {
            return String::new();
        };
        entry
            .get("name")
            .and_then(serde_json::Value::as_str)
            .map(sanitize_cat_name_tag)
            .unwrap_or_default()
    }

    /// Return the visible `catNameTags.<breed>.name` when `!hidden` and `name` is non-empty.
    pub fn visible_cat_name_tag(&self, breed_id: &str) -> Option<String> {
        let tags = self.extra.get(EXTRA_KEY_CAT_NAME_TAGS)?.as_object()?;
        let raw_breed = breed_id.trim();
        let canonical = canonical_breed_id(raw_breed);
        let entry = tags
            .get(raw_breed)
            .or_else(|| tags.get(canonical))?
            .as_object()?;
        let hidden = entry
            .get("hidden")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        if hidden {
            return None;
        }
        let clean = entry
            .get("name")
            .and_then(serde_json::Value::as_str)
            .map(sanitize_cat_name_tag)?;
        if clean.is_empty() {
            None
        } else {
            Some(clean)
        }
    }

    /// Update `catNameTags.<breed>.name` in place inside `self.extra`, preserving existing
    /// `hidden`, `material`, unknown sub-fields, and all other breed entries losslessly.
    ///
    /// Returns `true` when `self.extra` changed.
    pub fn set_cat_name_tag_name(&mut self, breed_id: &str, raw_name: &str) -> bool {
        let clean_name = sanitize_cat_name_tag(raw_name);
        let raw_breed = breed_id.trim();
        let canonical = canonical_breed_id(raw_breed);

        let existing_key = self
            .extra
            .get(EXTRA_KEY_CAT_NAME_TAGS)
            .and_then(serde_json::Value::as_object)
            .and_then(|tags| {
                if !raw_breed.is_empty() && tags.contains_key(raw_breed) {
                    Some(raw_breed.to_string())
                } else if tags.contains_key(canonical) {
                    Some(canonical.to_string())
                } else {
                    None
                }
            });

        if existing_key.is_none() && clean_name.is_empty() {
            return false;
        }

        if !self
            .extra
            .get(EXTRA_KEY_CAT_NAME_TAGS)
            .is_some_and(serde_json::Value::is_object)
        {
            self.extra.insert(
                EXTRA_KEY_CAT_NAME_TAGS.to_string(),
                serde_json::Value::Object(serde_json::Map::new()),
            );
        }

        let Some(tags_map) = self
            .extra
            .get_mut(EXTRA_KEY_CAT_NAME_TAGS)
            .and_then(serde_json::Value::as_object_mut)
        else {
            return false;
        };

        let target_key = existing_key.unwrap_or_else(|| canonical.to_string());
        if let Some(entry_obj) = tags_map
            .get_mut(&target_key)
            .and_then(serde_json::Value::as_object_mut)
        {
            let prev = entry_obj
                .get("name")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            if prev == clean_name {
                return false;
            }
            entry_obj.insert("name".to_string(), serde_json::Value::String(clean_name));
            true
        } else {
            let mut entry_obj = serde_json::Map::new();
            entry_obj.insert("hidden".to_string(), serde_json::Value::Bool(false));
            entry_obj.insert("name".to_string(), serde_json::Value::String(clean_name));
            entry_obj.insert(
                "material".to_string(),
                serde_json::Value::String("silver".to_string()),
            );
            tags_map.insert(target_key, serde_json::Value::Object(entry_obj));
            true
        }
    }

    /// Read configured `catNameTags.<breed>.material` from `self.extra` (defaulting to [`NameTagMaterial::Silver`]).
    pub fn cat_name_tag_material(&self, breed_id: &str) -> NameTagMaterial {
        let Some(tags) = self
            .extra
            .get(EXTRA_KEY_CAT_NAME_TAGS)
            .and_then(serde_json::Value::as_object)
        else {
            return NameTagMaterial::Silver;
        };
        let raw_breed = breed_id.trim();
        let canonical = canonical_breed_id(raw_breed);
        tags.get(raw_breed)
            .or_else(|| tags.get(canonical))
            .and_then(serde_json::Value::as_object)
            .and_then(|entry| entry.get("material"))
            .and_then(serde_json::Value::as_str)
            .map(NameTagMaterial::from_wire_str)
            .unwrap_or(NameTagMaterial::Silver)
    }

    /// Resolve `self.keyboard_orientation` into [`KeyboardOrientation`] (defaulting to [`KeyboardOrientation::Cat`]).
    pub fn keyboard_orientation_mode(&self) -> KeyboardOrientation {
        KeyboardOrientation::from_wire_str(&self.keyboard_orientation)
    }

    /// Update `self.keyboard_orientation` (`"cat" | "viewer"`).
    pub fn set_keyboard_orientation_mode(&mut self, orientation: KeyboardOrientation) {
        self.keyboard_orientation = orientation.as_wire_str().to_string();
    }

    /// Resolve `self.render_mode` into [`RenderMode`] (defaulting to [`RenderMode::TwoD`]).
    pub fn render_mode_enum(&self) -> RenderMode {
        RenderMode::from_wire_str(&self.render_mode)
    }

    /// Update `self.render_mode` (`"2d" | "3d"`).
    pub fn set_render_mode_enum(&mut self, mode: RenderMode) {
        self.render_mode = mode.as_wire_str().to_string();
    }

    /// Read configured `tailKeyMode` from `self.extra` (defaulting to [`TailKeyMode::Smart`]).
    pub fn tail_key_mode(&self) -> TailKeyMode {
        self.extra
            .get(EXTRA_KEY_TAIL_KEY_MODE)
            .and_then(serde_json::Value::as_str)
            .map(TailKeyMode::from_wire_str)
            .unwrap_or(TailKeyMode::Smart)
    }

    /// Persist `tailKeyMode` (`"smart" | "edge" | "custom" | "off"`) into `self.extra` without
    /// altering `tailKeyIds` or any other `extra` fields.
    pub fn set_tail_key_mode(&mut self, mode: TailKeyMode) {
        self.extra.insert(
            EXTRA_KEY_TAIL_KEY_MODE.to_string(),
            serde_json::Value::String(mode.as_wire_str().to_string()),
        );
    }

    /// Read configured `tailKeyIds` from `self.extra` (falling back to [`DEFAULT_TAIL_KEY_IDS`] when unset).
    pub fn tail_key_ids(&self) -> Vec<String> {
        let Some(arr) = self
            .extra
            .get(EXTRA_KEY_TAIL_KEY_IDS)
            .and_then(serde_json::Value::as_array)
        else {
            return DEFAULT_TAIL_KEY_IDS
                .iter()
                .map(|s| (*s).to_string())
                .collect();
        };
        let mut out = Vec::with_capacity(arr.len());
        for item in arr.iter().filter_map(serde_json::Value::as_str) {
            let clean = item.trim().to_ascii_lowercase();
            if !clean.is_empty() && !out.contains(&clean) {
                out.push(clean);
            }
        }
        out
    }

    /// Persist `tailKeyIds` (`Vec<String>`) into `self.extra` losslessly.
    pub fn set_tail_key_ids(&mut self, ids: Vec<String>) {
        let mut clean_ids = Vec::with_capacity(ids.len());
        for raw in ids {
            let clean = raw.trim().to_ascii_lowercase();
            if !clean.is_empty() && !clean_ids.contains(&clean) {
                clean_ids.push(clean);
            }
        }
        self.extra.insert(
            EXTRA_KEY_TAIL_KEY_IDS.to_string(),
            serde_json::Value::Array(
                clean_ids
                    .into_iter()
                    .map(serde_json::Value::String)
                    .collect(),
            ),
        );
    }

    /// Returns `true` when `hoverFadeMode` in `self.extra` enables hover dimming (`"off"` by default).
    pub fn hover_fade_enabled(&self) -> bool {
        match self.extra.get(EXTRA_KEY_HOVER_FADE_MODE) {
            Some(serde_json::Value::Bool(b)) => *b,
            Some(serde_json::Value::String(s)) => matches!(
                s.trim().to_ascii_lowercase().as_str(),
                "on" | "fade" | "always" | "true" | "1" | "ctrl" | "locked"
            ),
            _ => false,
        }
    }

    /// Persist `hoverFadeMode` (`"locked"` or `"off"`) in `self.extra` so official KuroCat
    /// preserves the setting instead of resetting unrecognized values to `"off"`.
    pub fn set_hover_fade_enabled(&mut self, enabled: bool) {
        let val = if enabled { "locked" } else { "off" };
        self.extra.insert(
            EXTRA_KEY_HOVER_FADE_MODE.to_string(),
            serde_json::Value::String(val.to_string()),
        );
    }

    /// Returns `true` when `autostart` in `self.extra` is enabled (`false` by default).
    pub fn autostart_enabled(&self) -> bool {
        match self.extra.get(EXTRA_KEY_AUTOSTART) {
            Some(serde_json::Value::Bool(b)) => *b,
            Some(serde_json::Value::String(s)) => matches!(
                s.trim().to_ascii_lowercase().as_str(),
                "true" | "1" | "on" | "yes"
            ),
            _ => false,
        }
    }

    /// Persist `autostart` (`bool`) in `self.extra`.
    pub fn set_autostart_enabled(&mut self, enabled: bool) {
        self.extra.insert(
            EXTRA_KEY_AUTOSTART.to_string(),
            serde_json::Value::Bool(enabled),
        );
    }

    /// Returns `true` when volumetric 3D plush fur shells (`PlushShells`) are enabled
    /// (`settings.json` `extra["plushFur3d"]`, default `true`).
    pub fn plush_fur_3d_enabled(&self) -> bool {
        match self.extra.get(EXTRA_KEY_PLUSH_FUR_3D) {
            Some(serde_json::Value::Bool(b)) => *b,
            Some(serde_json::Value::String(s)) => !matches!(
                s.trim().to_ascii_lowercase().as_str(),
                "false" | "0" | "off" | "no"
            ),
            _ => true,
        }
    }

    /// Persist `plushFur3d` (`bool`) inside `ProfileSettings.extra` losslessly without disturbing
    /// any unknown or official fields.
    pub fn set_plush_fur_3d_enabled(&mut self, enabled: bool) {
        self.extra.insert(
            EXTRA_KEY_PLUSH_FUR_3D.to_string(),
            serde_json::Value::Bool(enabled),
        );
    }
}

/// Sanitize optional `KUROCAT_DEV_PROFILE` suffix for isolated multi-instance testing.
pub fn sanitize_dev_profile_suffix(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 24 {
        return None;
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return None;
    }
    Some(trimmed.to_ascii_lowercase())
}

pub(crate) fn resolve_profile_dir_from_env(
    xdg_config_home: Option<&str>,
    home: Option<&str>,
    dev_profile: Option<&str>,
) -> PathBuf {
    let folder = dev_profile
        .and_then(sanitize_dev_profile_suffix)
        .map_or_else(
            || "kuro-cat-pet".to_string(),
            |suffix| format!("kuro-cat-pet-profile-{suffix}"),
        );

    if let Some(xdg) = xdg_config_home {
        let trimmed = xdg.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join(folder);
        }
    }
    if let Some(home) = home {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join(".config").join(folder);
        }
    }
    PathBuf::from(".").join(".config").join(folder)
}

/// Resolve the default `~/.config/kuro-cat-pet` directory (honoring `XDG_CONFIG_HOME`
/// before `HOME` and `KUROCAT_DEV_PROFILE` if set).
pub fn default_profile_dir() -> PathBuf {
    resolve_profile_dir_from_env(
        std::env::var("XDG_CONFIG_HOME").ok().as_deref(),
        std::env::var("HOME").ok().as_deref(),
        std::env::var("KUROCAT_DEV_PROFILE").ok().as_deref(),
    )
}

/// Return `<profile_dir>/settings.json`.
pub fn settings_path_in(profile_dir: &Path) -> PathBuf {
    profile_dir.join(SETTINGS_FILE_NAME)
}

/// Return `<profile_dir>/.client-uid`.
pub fn client_uid_path_in(profile_dir: &Path) -> PathBuf {
    profile_dir.join(CLIENT_UID_FILE_NAME)
}

/// Atomically write `bytes` to `path` via a sibling temporary file + `sync_all` + `rename`
/// so target files are never truncated or half-written on crash.
pub fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static NEXT_TMP_ID: AtomicUsize = AtomicUsize::new(1);

    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    if !parent.as_os_str().is_empty() {
        fs::create_dir_all(parent)?;
    }

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("kurocat");
    let seq = NEXT_TMP_ID.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(".{file_name}.{}.{seq}.tmp", std::process::id());
    let tmp_path = parent.join(tmp_name);

    let write_result = (|| -> std::io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    Ok(())
}

/// Load and normalize `ProfileSettings` from an explicit `settings.json` file path.
pub fn load_settings_from_path(settings_path: &Path) -> Result<ProfileSettings, ProfileError> {
    let raw = fs::read_to_string(settings_path).map_err(|source| ProfileError::Io {
        path: settings_path.to_path_buf(),
        source,
    })?;
    let parsed: ProfileSettings =
        serde_json::from_str(&raw).map_err(|source| ProfileError::Json {
            path: settings_path.to_path_buf(),
            source,
        })?;
    Ok(parsed.normalized())
}

/// Load `ProfileSettings` from `<profile_dir>/settings.json`, returning `ProfileSettings::default()`
/// when the file does not exist or cannot be parsed.
pub fn load_settings_or_default_in(profile_dir: &Path) -> ProfileSettings {
    let path = settings_path_in(profile_dir);
    match load_settings_from_path(&path) {
        Ok(settings) => settings,
        Err(err) => {
            if path.exists() {
                tracing::warn!(
                    "falling back to default settings for {}: {err}",
                    path.display()
                );
            }
            ProfileSettings::default()
        }
    }
}

/// Load `ProfileSettings` from the default `~/.config/kuro-cat-pet/settings.json` path.
pub fn load_settings() -> Result<ProfileSettings, ProfileError> {
    load_settings_from_path(&settings_path_in(&default_profile_dir()))
}

/// Load `ProfileSettings` from `~/.config/kuro-cat-pet/settings.json` or fall back to defaults.
pub fn load_settings_or_default() -> ProfileSettings {
    load_settings_or_default_in(&default_profile_dir())
}

/// Normalize and atomically save `ProfileSettings` as pretty-printed JSON to `settings_path`.
pub fn save_settings_to_path(
    settings_path: &Path,
    settings: &ProfileSettings,
) -> Result<(), ProfileError> {
    let normalized = settings.clone().normalized();
    let mut json =
        serde_json::to_string_pretty(&normalized).map_err(|source| ProfileError::Json {
            path: settings_path.to_path_buf(),
            source,
        })?;
    json.push('\n');
    atomic_write_bytes(settings_path, json.as_bytes()).map_err(|source| ProfileError::Io {
        path: settings_path.to_path_buf(),
        source,
    })
}

/// Normalize and atomically save `ProfileSettings` to `<profile_dir>/settings.json`.
pub fn save_settings_in(
    profile_dir: &Path,
    settings: &ProfileSettings,
) -> Result<(), ProfileError> {
    save_settings_to_path(&settings_path_in(profile_dir), settings)
}

/// Normalize and atomically save `ProfileSettings` to `~/.config/kuro-cat-pet/settings.json`.
pub fn save_settings(settings: &ProfileSettings) -> Result<(), ProfileError> {
    save_settings_in(&default_profile_dir(), settings)
}

fn is_unambiguous_7char_uid_body(body: &str) -> bool {
    body.len() == 7 && body.bytes().all(|b| VISIT_UID_ALPHABET.contains(&b))
}

fn is_legacy_6digit_uid_body(body: &str) -> bool {
    body.len() == 6 && body.bytes().all(|b| b.is_ascii_digit())
}

fn is_canonical_vanity_visit_uid(lower: &str) -> bool {
    let bytes = lower.as_bytes();
    if !(3..=20).contains(&bytes.len()) {
        return false;
    }
    if lower.starts_with("kc-") || lower.starts_with("anon-") {
        return false;
    }
    bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
}

/// Returns `true` when `uid` matches official KuroCat `UID_PATTERN`
/// (`KC-XXXXXXX`, legacy `KC-DDDDDD`, or canonical lowercase vanity UID starting with `[a-z]`).
pub fn is_valid_visit_uid(uid: &str) -> bool {
    if let Some(body) = uid.strip_prefix("KC-") {
        return is_unambiguous_7char_uid_body(body) || is_legacy_6digit_uid_body(body);
    }
    is_canonical_vanity_visit_uid(uid)
}

/// Normalize user-entered or wire Visit UID strings identically to official `normalizeUidInput`
/// (`visitTypes.ts`), returning the normalized candidate string (which callers can check with
/// [`is_valid_visit_uid`], or use [`normalize_visit_uid`] directly).
pub fn normalize_visit_uid_input(raw: &str) -> String {
    let compact: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.is_empty() {
        return String::new();
    }

    let upper = compact.to_ascii_uppercase();
    if let Some(body) = upper.strip_prefix("KC-") {
        if is_unambiguous_7char_uid_body(body) || is_legacy_6digit_uid_body(body) {
            return upper;
        }
    }

    if upper.starts_with("KC") {
        let stripped = upper
            .strip_prefix("KC-")
            .or_else(|| upper.strip_prefix("KC"));
        if let Some(rest) = stripped {
            let body: String = rest.chars().filter(|c| *c != '-').collect();
            if is_unambiguous_7char_uid_body(&body) || is_legacy_6digit_uid_body(&body) {
                return format!("KC-{body}");
            }
            if upper.starts_with("KC-")
                || rest.starts_with('-')
                || body.bytes().any(|b| b.is_ascii_digit())
            {
                return upper;
            }
        }
    }

    let body_no_dash: String = upper.chars().filter(|c| *c != '-').collect();
    if is_legacy_6digit_uid_body(&body_no_dash) {
        return format!("KC-{body_no_dash}");
    }
    if is_unambiguous_7char_uid_body(&body_no_dash)
        && body_no_dash.bytes().any(|b| VISIT_UID_DIGITS.contains(&b))
        && !compact.contains('_')
    {
        return format!("KC-{body_no_dash}");
    }

    let lower = compact.to_ascii_lowercase();
    if is_canonical_vanity_visit_uid(&lower) {
        return lower;
    }

    upper
}

/// Normalize and validate a Visit UID in a single step, returning `Some(canonical_uid)` only
/// when the normalized string satisfies [`is_valid_visit_uid`].
pub fn normalize_visit_uid(raw: &str) -> Option<String> {
    let clean = normalize_visit_uid_input(raw);
    if !clean.is_empty() && is_valid_visit_uid(&clean) {
        Some(clean)
    } else {
        None
    }
}

/// Validate and normalize an existing `.client-uid` string using the unified official
/// Visit UID rules (matching `updater.rs` and `visitTypes.ts` so every crate agrees).
pub fn normalize_client_uid(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    normalize_visit_uid(trimmed)
}

/// Generate a fresh official KuroCat Visit UID (`KC-XXXXXXX`, 7 chars from the 31-char
/// unambiguous alphabet with at least 1 digit and 1 letter) using OS randomness.
pub fn generate_client_uid() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(1);

    let mut entropy = [0u8; 32];
    let mut got_urandom = false;
    if let Ok(mut urandom) = fs::File::open("/dev/urandom") {
        got_urandom = urandom.read_exact(&mut entropy).is_ok();
    }

    if !got_urandom {
        let now_nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let pid = u64::from(std::process::id());
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        for chunk_idx in 0..4 {
            let mut hasher = RandomState::new().build_hasher();
            hasher.write_u128(now_nanos);
            hasher.write_u64(pid);
            hasher.write_u64(seq.wrapping_add(chunk_idx as u64));
            let val = hasher.finish().to_le_bytes();
            entropy[chunk_idx * 8..(chunk_idx + 1) * 8].copy_from_slice(&val);
        }
    } else {
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed).to_le_bytes();
        for (i, b) in seq.iter().enumerate() {
            entropy[24 + i] ^= *b;
        }
    }

    let mut chars = [0u8; 7];
    for i in 0..7 {
        let v = u16::from_le_bytes([entropy[i * 2], entropy[i * 2 + 1]]) as usize;
        chars[i] = VISIT_UID_ALPHABET[v % VISIT_UID_ALPHABET.len()];
    }

    if !chars.iter().any(|b| VISIT_UID_DIGITS.contains(b)) {
        let pos = (entropy[14] as usize) % 7;
        let pick = (entropy[15] as usize) % VISIT_UID_DIGITS.len();
        chars[pos] = VISIT_UID_DIGITS[pick];
    }
    if !chars.iter().any(|b| VISIT_UID_LETTERS.contains(b)) {
        let pos = (entropy[16] as usize) % 7;
        let digit_count = chars
            .iter()
            .filter(|b| VISIT_UID_DIGITS.contains(b))
            .count();
        let alt_pos = if VISIT_UID_DIGITS.contains(&chars[pos]) && digit_count == 1 {
            (pos + 1) % 7
        } else {
            pos
        };
        let pick = (entropy[17] as usize) % VISIT_UID_LETTERS.len();
        chars[alt_pos] = VISIT_UID_LETTERS[pick];
    }

    let body = std::str::from_utf8(&chars).unwrap_or("7K9M3P2");
    format!("KC-{body}")
}

/// Read `<profile_dir>/.client-uid` if present and valid; otherwise generate a new official
/// UID and persist it atomically.
pub fn load_or_create_client_uid_in(profile_dir: &Path) -> Result<String, ProfileError> {
    let uid_path = client_uid_path_in(profile_dir);
    if let Ok(existing) = fs::read_to_string(&uid_path) {
        if let Some(valid) = normalize_client_uid(&existing) {
            return Ok(valid);
        }
    }

    let uid = generate_client_uid();
    atomic_write_bytes(&uid_path, uid.as_bytes()).map_err(|source| ProfileError::Io {
        path: uid_path,
        source,
    })?;
    Ok(uid)
}

/// Read or create `~/.config/kuro-cat-pet/.client-uid`.
pub fn load_or_create_client_uid() -> Result<String, ProfileError> {
    load_or_create_client_uid_in(&default_profile_dir())
}

/// Resolve `<XDG_CONFIG_HOME or HOME/.config>/autostart/org.kurocat.wayland.desktop`
/// without touching any path outside user config (`None` when neither env var is set).
pub fn resolve_autostart_desktop_path_from_env(
    xdg_config_home: Option<&str>,
    home: Option<&str>,
) -> Option<PathBuf> {
    if let Some(xdg) = xdg_config_home.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(autostart_desktop_path_in(Path::new(xdg)));
    }
    if let Some(home_dir) = home.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(autostart_desktop_path_in(
            &Path::new(home_dir).join(".config"),
        ));
    }
    None
}

/// Resolve the default user XDG autostart desktop entry path from process environment.
pub fn default_autostart_desktop_path() -> Option<PathBuf> {
    resolve_autostart_desktop_path_from_env(
        std::env::var("XDG_CONFIG_HOME").ok().as_deref(),
        std::env::var("HOME").ok().as_deref(),
    )
}

/// Return `<config_home_dir>/autostart/org.kurocat.wayland.desktop`.
pub fn autostart_desktop_path_in(config_home_dir: &Path) -> PathBuf {
    config_home_dir
        .join("autostart")
        .join(AUTOSTART_DESKTOP_FILE_NAME)
}

/// Strip any trailing Linux `/proc/self/exe` `" (deleted)"` suffix from an executable path
/// (falling back to `"/usr/bin/kurocat-wayland"` if empty).
pub fn sanitize_autostart_exec_path(exec_path: &Path) -> PathBuf {
    let raw = exec_path.to_string_lossy();
    let trimmed = raw.trim();
    let stripped = trimmed.strip_suffix(" (deleted)").unwrap_or(trimmed).trim();
    if stripped.is_empty() {
        PathBuf::from("/usr/bin/kurocat-wayland")
    } else {
        PathBuf::from(stripped)
    }
}

fn format_desktop_exec_arg(exec_path: &Path) -> String {
    let sanitized = sanitize_autostart_exec_path(exec_path);
    let raw = sanitized.to_string_lossy();
    let clean = raw.as_ref();
    let needs_quoting = clean.chars().any(|c| {
        c.is_whitespace()
            || matches!(
                c,
                '"' | '\''
                    | '\\'
                    | '>'
                    | '<'
                    | '~'
                    | '|'
                    | '&'
                    | ';'
                    | '$'
                    | '*'
                    | '?'
                    | '#'
                    | '('
                    | ')'
                    | '`'
            )
    });
    if !needs_quoting {
        return clean.to_string();
    }
    let mut escaped = String::with_capacity(clean.len() + 4);
    escaped.push('"');
    for ch in clean.chars() {
        if matches!(ch, '"' | '`' | '$' | '\\') {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped.push('"');
    escaped
}

fn build_autostart_desktop_entry(exec_path: &Path) -> String {
    let exec_field = format_desktop_exec_arg(exec_path);
    format!(
        "[Desktop Entry]\n\
         Name=KuroCat Wayland\n\
         Name[zh_CN]=KuroCat 小黑猫 (Wayland)\n\
         Comment=Pure-Rust Wayland-native desktop cat typing & online visit companion\n\
         Comment[zh_CN]=纯 Rust 原生 Wayland 桌面打字伴侣猫（兼容官方联机串门）\n\
         Exec={exec_field}\n\
         Icon=org.kurocat.wayland\n\
         Terminal=false\n\
         Type=Application\n\
         Categories=Utility;Amusement;\n\
         StartupNotify=false\n\
         StartupWMClass=org.kurocat.wayland\n\
         X-GNOME-Autostart-enabled=true\n"
    )
}

fn parse_desktop_exec_tokens(raw_exec: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut quote: Option<char> = None;
    let mut chars = raw_exec.chars().peekable();

    while let Some(ch) = chars.next() {
        match quote {
            Some('"') => {
                if ch == '"' {
                    quote = None;
                } else if ch == '\\' {
                    if let Some(escaped) = chars.next() {
                        current.push(escaped);
                    }
                } else {
                    current.push(ch);
                }
            }
            Some('\'') => {
                if ch == '\'' {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            Some(_) => unreachable!(),
            None => {
                if ch.is_ascii_whitespace() {
                    if in_token {
                        tokens.push(std::mem::take(&mut current));
                        in_token = false;
                    }
                } else if ch == '"' || ch == '\'' {
                    in_token = true;
                    quote = Some(ch);
                } else if ch == '\\' {
                    in_token = true;
                    if let Some(escaped) = chars.next() {
                        current.push(escaped);
                    }
                } else {
                    in_token = true;
                    current.push(ch);
                }
            }
        }
    }
    if in_token {
        tokens.push(current);
    }
    tokens
}

fn exec_value_targets_kurocat_wayland(raw_exec: &str) -> bool {
    let tokens = parse_desktop_exec_tokens(raw_exec);
    let mut idx = 0;
    if let Some(first) = tokens.first() {
        let first_trimmed = first.trim();
        let first_clean = first_trimmed
            .strip_suffix(" (deleted)")
            .unwrap_or(first_trimmed);
        let first_name = Path::new(first_clean).file_name().and_then(|n| n.to_str());
        if first_name == Some("env") {
            idx = 1;
            while let Some(tok) = tokens.get(idx) {
                if tok == "--" {
                    idx += 1;
                    break;
                }
                if tok.starts_with('-') || tok.contains('=') {
                    idx += 1;
                    continue;
                }
                break;
            }
        }
    }
    let Some(cmd_raw) = tokens.get(idx) else {
        return false;
    };
    let cmd_trimmed = cmd_raw.trim();
    let cmd_clean = cmd_trimmed
        .strip_suffix(" (deleted)")
        .unwrap_or(cmd_trimmed)
        .trim();
    if cmd_clean.is_empty() {
        return false;
    }
    Path::new(cmd_clean)
        .file_name()
        .and_then(|name| name.to_str())
        == Some("kurocat-wayland")
}

fn desktop_entry_exec_targets_kurocat_wayland(content: &str) -> bool {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let mut saw_section = false;
    let mut in_desktop_entry = false;
    let mut saw_exec = false;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            saw_section = true;
            in_desktop_entry = line == "[Desktop Entry]";
            continue;
        }
        if saw_section && !in_desktop_entry {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim() == "Exec" {
            if !exec_value_targets_kurocat_wayland(value) {
                return false;
            }
            saw_exec = true;
        }
    }

    saw_exec
}

fn cleanup_legacy_kurocat_wayland_autostart(desktop_path: &Path) -> Result<(), ProfileError> {
    let Some(parent_dir) = desktop_path.parent() else {
        return Ok(());
    };
    let legacy_path = parent_dir.join(LEGACY_AUTOSTART_DESKTOP_FILE_NAME);
    if legacy_path == desktop_path {
        return Ok(());
    }
    let bytes = match fs::read(&legacy_path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Ok(()),
    };
    let Ok(content) = std::str::from_utf8(&bytes) else {
        return Ok(());
    };
    if !desktop_entry_exec_targets_kurocat_wayland(content) {
        return Ok(());
    }
    match fs::remove_file(&legacy_path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(ProfileError::Io {
            path: legacy_path,
            source,
        }),
    }
}

/// Atomically create or remove the XDG autostart desktop entry at an explicit `desktop_path`,
/// while safely removing an obsolete sibling `com.kurocat.pet.desktop` **only** if its
/// `[Desktop Entry]` `Exec=` command targets `kurocat-wayland`.
pub fn sync_xdg_autostart_at(
    desktop_path: &Path,
    enabled: bool,
    exec_path: &Path,
) -> Result<(), ProfileError> {
    if enabled {
        let entry = build_autostart_desktop_entry(exec_path);
        atomic_write_bytes(desktop_path, entry.as_bytes()).map_err(|source| ProfileError::Io {
            path: desktop_path.to_path_buf(),
            source,
        })?;
    } else {
        match fs::remove_file(desktop_path) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => {
                return Err(ProfileError::Io {
                    path: desktop_path.to_path_buf(),
                    source,
                });
            }
        }
    }
    cleanup_legacy_kurocat_wayland_autostart(desktop_path)
}

/// Atomically create or remove `<config_home_dir>/autostart/org.kurocat.wayland.desktop`,
/// migrating any legacy `kurocat-wayland` `com.kurocat.pet.desktop` sibling without
/// touching official KuroCat autostart entries.
pub fn sync_xdg_autostart_in(
    config_home_dir: &Path,
    enabled: bool,
    exec_path: &Path,
) -> Result<PathBuf, ProfileError> {
    let path = autostart_desktop_path_in(config_home_dir);
    sync_xdg_autostart_at(&path, enabled, exec_path)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::tempdir;

    #[test]
    fn lossless_round_trip_preserves_every_unknown_and_phase2_field() {
        let dir = tempdir().expect("create temp dir");
        let settings_path = settings_path_in(dir.path());

        let raw_fixture = r#"{
            "x": 1420,
            "y": 860,
            "macOriginX": 312.5,
            "macOriginY": 44.0,
            "displayId": "DP-2",
            "scale": 1.35,
            "opacity": 0.92,
            "alwaysOnTop": true,
            "yieldOnFullscreen": true,
            "clickThroughLocked": false,
            "showKeyBubbles": true,
            "soundEnabled": true,
            "idlePurrEnabled": true,
            "typingSoundEnabled": true,
            "soundVolume": 0.75,
            "soundMuted": false,
            "expressionHotkeys": true,
            "pauseHotkey": "Ctrl+Alt+P",
            "desktopHudMode": "always",
            "hudHotkey": "Alt+Shift+H",
            "autostart": false,
            "autostartAdmin": false,
            "catBreed": "ragdoll",
            "laoWuHandover": true,
            "mcpEnabled": true,
            "mcpPort": 27420,
            "askBubbleEnabled": true,
            "keyboardLayout": "98",
            "trackpadEnabled": true,
            "whiteKeyboard": true,
            "keyboardOrientation": "viewer",
            "privacyPasswordGuard": true,
            "hideFromCapture": false,
            "tailKeyMode": "custom",
            "tailKeyIds": ["enter", "space", "esc"],
            "obsEnabled": false,
            "obsPort": 27421,
            "obsHidePet": false,
            "obsEyeAnchor": "top-right",
            "liveCaptureEnabled": false,
            "liveChromaColor": "green",
            "liveHidePet": false,
            "renderMode": "3d",
            "collarColor": "pink",
            "catNameTags": {
                "ragdoll": {
                    "hidden": false,
                    "name": "糯米",
                    "material": "rose"
                }
            },
            "headphoneMode": "on",
            "tabletMode": "auto",
            "gamepadMode": "ps5",
            "eyeGazeMode": "cursor",
            "hoverFadeMode": "off",
            "fpsCap": 60,
            "language": "zh-CN",
            "treatFlavor": "salmon",
            "treatFedCount": 42,
            "companionMode": "quiet",
            "companionBubbleStyle": "text",
            "companionNightLamp": false,
            "menuWidth": 420.0,
            "menuHeight": 640.0,
            "menuPinned": true,
            "visitGuestShowTyping": false,
            "futurePhase2Nested": {
                "plazaRoom": "sakura-2",
                "accessories": [1, 2, 3],
                "nullableField": null
            }
        }"#;
        let official_fixture: serde_json::Value =
            serde_json::from_str(raw_fixture).expect("parse official fixture");

        fs::write(&settings_path, raw_fixture).unwrap();

        let mut loaded = load_settings_from_path(&settings_path).expect("load fixture");
        assert_eq!(loaded.x, Some(1420));
        assert_eq!(loaded.y, Some(860));
        assert_eq!(loaded.display_id.as_deref(), Some("DP-2"));
        assert_eq!(loaded.scale, 1.35);
        assert_eq!(loaded.opacity, 0.92);
        assert!(loaded.yield_on_fullscreen);
        assert!(loaded.idle_purr_enabled);
        assert!(loaded.typing_sound_enabled);
        assert_eq!(loaded.sound_volume, 0.75);
        assert_eq!(loaded.pause_hotkey, "Ctrl+Alt+P");
        assert_eq!(loaded.cat_breed, "ragdoll");
        assert_eq!(loaded.keyboard_layout, "98");
        assert!(loaded.trackpad_enabled);
        assert!(loaded.white_keyboard);
        assert_eq!(loaded.keyboard_orientation, "viewer");
        assert_eq!(loaded.render_mode, "3d");
        assert_eq!(loaded.render_mode_enum(), RenderMode::ThreeD);
        assert!(!loaded.extra.contains_key("renderMode"));
        assert_eq!(loaded.companion_mode, "quiet");
        assert!(!loaded.companion_night_lamp);
        assert_eq!(loaded.menu_width, Some(420.0));
        assert_eq!(loaded.menu_height, Some(640.0));
        assert!(loaded.menu_pinned);
        assert!(!loaded.visit_guest_show_typing);

        // Mutate one known field, save, and verify all unknown fields survive verbatim.
        loaded.scale = 1.5;
        save_settings_to_path(&settings_path, &loaded).expect("save updated settings");

        let saved_value: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&settings_path).unwrap()).unwrap();

        let mut expected = official_fixture;
        expected["scale"] = json!(1.5);
        assert_eq!(saved_value, expected);
    }

    #[test]
    fn clamps_numeric_ranges_and_applies_backward_compatible_defaults() {
        let dir = tempdir().expect("create temp dir");
        let settings_path = settings_path_in(dir.path());

        // Minimal old settings.json missing newer fields + out-of-range numeric values
        let out_of_range = json!({
            "scale": 9.9,
            "opacity": 0.01,
            "soundVolume": -0.5,
            "menuWidth": 120.0,
            "menuHeight": 2400.0
        });
        fs::write(&settings_path, out_of_range.to_string()).unwrap();

        let loaded = load_settings_from_path(&settings_path).expect("load clamped settings");
        assert_eq!(loaded.scale, SCALE_MAX); // 2.5
        assert_eq!(loaded.opacity, OPACITY_MIN); // 0.2
        assert_eq!(loaded.sound_volume, SOUND_VOLUME_MIN); // 0.0
        assert_eq!(loaded.menu_width, Some(MENU_WIDTH_MIN)); // 260.0
        assert_eq!(loaded.menu_height, Some(MENU_HEIGHT_MAX)); // 1100.0
        assert!(!loaded.menu_pinned);
        assert!(loaded.visit_guest_show_typing);
        assert_eq!(loaded.cat_breed, "black");
        assert_eq!(loaded.render_mode, "2d");
        assert_eq!(loaded.render_mode_enum(), RenderMode::TwoD);

        // Verify lower/upper opposite bounds, official 0.2/0.25 scale, percentage normalization, and non-finite handling
        assert_eq!(normalize_scale(0.1), 0.2);
        assert_eq!(normalize_scale(0.2), 0.2);
        assert_eq!(normalize_scale(0.25), 0.25);
        assert_eq!(normalize_scale(f64::NAN), 1.0);
        assert!((normalize_opacity(65.0) - 0.65).abs() < 1e-6);
        assert!((normalize_opacity(10.0) - 0.2).abs() < 1e-6);
        assert!((normalize_opacity(100.0) - 1.0).abs() < 1e-6);
        assert_eq!(normalize_opacity(3.0), 1.0);
        assert_eq!(normalize_opacity(f64::INFINITY), 1.0);
        assert!((normalize_sound_volume(65.0) - 0.65).abs() < 1e-6);
        assert!((normalize_sound_volume(10.0) - 0.1).abs() < 1e-6);
        assert!((normalize_sound_volume(100.0) - 1.0).abs() < 1e-6);
        assert_eq!(normalize_sound_volume(2.5), 1.0);
        assert_eq!(normalize_sound_volume(f64::NAN), 1.0);
        assert_eq!(normalize_menu_width(Some(999.0)), Some(720.0));
        assert_eq!(normalize_menu_width(Some(f64::NAN)), None);
        assert_eq!(normalize_menu_width(None), None);
        assert_eq!(normalize_menu_height(Some(100.0)), Some(360.0));
        assert_eq!(normalize_menu_height(Some(f64::NEG_INFINITY)), None);
    }

    #[test]
    fn atomic_write_leaves_no_temp_files_and_overwrites_cleanly() {
        let dir = tempdir().expect("create temp dir");
        let mut s = ProfileSettings {
            cat_breed: "calico".to_string(),
            ..Default::default()
        };
        save_settings_in(dir.path(), &s).expect("initial save");

        s.cat_breed = "siamese".to_string();
        s.x = Some(320);
        s.y = Some(180);
        save_settings_in(dir.path(), &s).expect("second save");

        let reloaded = load_settings_from_path(&settings_path_in(dir.path())).unwrap();
        assert_eq!(reloaded.cat_breed, "siamese");
        assert_eq!(reloaded.x, Some(320));

        for entry in fs::read_dir(dir.path()).unwrap() {
            let name = entry.unwrap().file_name().into_string().unwrap();
            assert!(
                !name.ends_with(".tmp"),
                "unexpected leftover temp file: {name}"
            );
        }
    }

    #[test]
    fn integer_json_numbers_deserialize_into_float_fields_with_flatten() {
        let dir = tempdir().expect("create temp dir");
        let path = settings_path_in(dir.path());
        fs::write(
            &path,
            r#"{"scale": 1, "opacity": 1, "soundVolume": 1, "menuWidth": 400, "menuHeight": 500, "customInt": 7}"#,
        )
        .unwrap();

        let loaded = load_settings_from_path(&path).expect("load integer json numbers");
        assert_eq!(loaded.scale, 1.0);
        assert_eq!(loaded.opacity, 1.0);
        assert_eq!(loaded.sound_volume, 1.0);
        assert_eq!(loaded.menu_width, Some(400.0));
        assert_eq!(loaded.menu_height, Some(500.0));
        assert_eq!(loaded.extra.get("customInt"), Some(&json!(7)));
    }

    #[test]
    fn client_uid_reuses_valid_existing_or_generates_and_persists_official_uid() {
        let dir = tempdir().expect("create temp dir");
        let uid_path = client_uid_path_in(dir.path());

        // 1. Absent -> generates official KC-XXXXXXX and persists it
        let generated = load_or_create_client_uid_in(dir.path()).expect("generate uid");
        assert!(generated.starts_with("KC-"), "unexpected uid: {generated}");
        assert_eq!(generated.len(), 10);
        assert_eq!(fs::read_to_string(&uid_path).unwrap(), generated);

        // Second call reuses exact persisted UID
        let reused = load_or_create_client_uid_in(dir.path()).expect("reuse uid");
        assert_eq!(reused, generated);

        // 2. Existing official UID with whitespace / lowercase prefix is trimmed & normalized
        fs::write(&uid_path, "  kc-7k9m3p2 \n").unwrap();
        assert_eq!(
            load_or_create_client_uid_in(dir.path()).unwrap(),
            "KC-7K9M3P2"
        );

        // 3. Existing vanity UID is normalized to canonical lowercase so kurocat-visit accepts it
        fs::write(&uid_path, "  A8B9C2D3\n").unwrap();
        assert_eq!(
            load_or_create_client_uid_in(dir.path()).unwrap(),
            "a8b9c2d3"
        );
        assert!(is_valid_visit_uid("a8b9c2d3"));
        assert!(!is_valid_visit_uid("A8B9C2D3"));
        assert_eq!(normalize_visit_uid("9bad"), None);
        assert_eq!(normalize_client_uid("9bad"), None);

        // 4. Corrupt/empty `.client-uid` is replaced with a fresh valid UID
        fs::write(&uid_path, "   \n").unwrap();
        let repaired = load_or_create_client_uid_in(dir.path()).unwrap();
        assert!(repaired.starts_with("KC-"));
        assert!(is_valid_visit_uid(&repaired));
        assert_eq!(fs::read_to_string(&uid_path).unwrap(), repaired);
    }

    #[test]
    fn xdg_config_home_takes_precedence_over_home_in_profile_dir() {
        assert_eq!(
            resolve_profile_dir_from_env(Some("/custom/xdg"), Some("/home/pigsy"), None),
            PathBuf::from("/custom/xdg/kuro-cat-pet")
        );
        assert_eq!(
            resolve_profile_dir_from_env(Some("  "), Some("/home/pigsy"), Some("cat2")),
            PathBuf::from("/home/pigsy/.config/kuro-cat-pet-profile-cat2")
        );
        assert_eq!(
            resolve_profile_dir_from_env(None, None, None),
            PathBuf::from("./.config/kuro-cat-pet")
        );
    }

    #[test]
    fn never_touches_phase2_profile_files() {
        let dir = tempdir().expect("create temp dir");
        let mut expected_contents = Vec::new();
        for name in UNTOUCHED_PHASE2_FILES {
            let p = dir.path().join(name);
            let payload = format!("{{\"sentinel\": \"{name}\", \"intact\": true}}\n");
            fs::write(&p, &payload).unwrap();
            expected_contents.push((p, payload));
        }

        let settings = load_settings_or_default_in(dir.path());
        save_settings_in(dir.path(), &settings).unwrap();
        let _uid = load_or_create_client_uid_in(dir.path()).unwrap();

        for (path, payload) in expected_contents {
            assert!(
                path.exists(),
                "Phase 2 file was deleted: {}",
                path.display()
            );
            assert_eq!(
                fs::read_to_string(&path).unwrap(),
                payload,
                "Phase 2 file was modified: {}",
                path.display()
            );
        }
    }

    #[test]
    fn display_id_normalizes_whitespace_omits_none_and_round_trips_losslessly() {
        let dir = tempdir().expect("create temp dir");
        let settings_path = settings_path_in(dir.path());

        // 1. Whitespace-padded displayId trims cleanly and serializes as `"displayId"`
        fs::write(
            &settings_path,
            r#"{"displayId": "  DP-2  ", "unknownField": "kept"}"#,
        )
        .unwrap();
        let mut loaded = load_settings_from_path(&settings_path).expect("load displayId");
        assert_eq!(loaded.display_id.as_deref(), Some("DP-2"));
        assert!(!loaded.extra.contains_key("displayId"));

        save_settings_to_path(&settings_path, &loaded).expect("save pinned displayId");
        let saved_pinned: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&settings_path).unwrap()).unwrap();
        assert_eq!(saved_pinned["displayId"], json!("DP-2"));
        assert_eq!(saved_pinned["unknownField"], json!("kept"));

        // 2. Clearing to None (`Auto`) omits `displayId` on save while preserving unknown fields
        loaded.display_id = None;
        save_settings_to_path(&settings_path, &loaded).expect("save auto displayId");
        let saved_auto: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&settings_path).unwrap()).unwrap();
        assert!(saved_auto.get("displayId").is_none());
        assert_eq!(saved_auto["unknownField"], json!("kept"));

        // 3. Explicit null or blank string in JSON normalizes to None (`Auto`)
        for blank in [r#"{"displayId": null}"#, r#"{"displayId": "   "}"#] {
            fs::write(&settings_path, blank).unwrap();
            let parsed = load_settings_from_path(&settings_path).expect("load blank displayId");
            assert_eq!(parsed.display_id, None);
        }
    }

    #[test]
    fn niri_compositor_awareness_rules_round_trip_in_extra_with_case_insensitive_matching() {
        let dir = tempdir().expect("create temp dir");
        let settings_path = settings_path_in(dir.path());

        // 1. Default profile omits local Niri keys on save while defaulting hideOnNiriOverview=true and niriHideAppIds=[]
        let untouched_raw = r#"{"catBreed": "black", "unknownOfficialField": 42}"#;
        fs::write(&settings_path, untouched_raw).unwrap();
        let mut settings = load_settings_from_path(&settings_path).expect("load untouched");
        assert!(settings.hide_on_niri_overview());
        assert!(settings.niri_hide_app_ids().is_empty());
        assert!(!settings.matches_niri_hide_app_id("mpv"));

        save_settings_to_path(&settings_path, &settings).expect("save untouched");
        let saved_untouched: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&settings_path).unwrap()).unwrap();
        assert!(saved_untouched
            .get(EXTRA_KEY_HIDE_ON_NIRI_OVERVIEW)
            .is_none());
        assert!(saved_untouched.get(EXTRA_KEY_NIRI_HIDE_APP_IDS).is_none());
        assert_eq!(saved_untouched["unknownOfficialField"], json!(42));

        // 2. Comma- and newline-separated parsing deduplicates case-insensitively while preserving display casing
        let parsed = parse_niri_hide_app_ids("  mpv , Steam_App_730\nOBS\r\nmpv,  , obs  ");
        assert_eq!(parsed, vec!["mpv", "Steam_App_730", "OBS"]);

        // 3. Updating rules persists cleanly inside `extra` and matches case-insensitively
        settings.set_hide_on_niri_overview(false);
        settings.set_niri_hide_app_ids(parsed);
        save_settings_to_path(&settings_path, &settings).expect("save niri rules");

        let saved_json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&settings_path).unwrap()).unwrap();
        assert_eq!(saved_json["hideOnNiriOverview"], json!(false));
        assert_eq!(
            saved_json["niriHideAppIds"],
            json!(["mpv", "Steam_App_730", "OBS"])
        );
        assert_eq!(saved_json["unknownOfficialField"], json!(42));

        let reloaded = load_settings_from_path(&settings_path).expect("reload niri rules");
        assert!(!reloaded.hide_on_niri_overview());
        assert_eq!(
            reloaded.niri_hide_app_ids(),
            vec!["mpv", "Steam_App_730", "OBS"]
        );
        assert!(reloaded.matches_niri_hide_app_id("MPV"));
        assert!(reloaded.matches_niri_hide_app_id("  steam_app_730 "));
        assert!(reloaded.matches_niri_hide_app_id("obs"));
        assert!(!reloaded.matches_niri_hide_app_id("foot"));
        assert!(!reloaded.matches_niri_hide_app_id("   "));
    }

    #[test]
    fn desk_peripherals_hidden_defaults_false_and_round_trips_losslessly_in_extra() {
        let dir = tempdir().expect("create temp dir");
        let settings_path = settings_path_in(dir.path());

        fs::write(
            &settings_path,
            r#"{"catBreed": "calico", "unknownKeep": 42}"#,
        )
        .unwrap();
        let mut loaded = load_settings_from_path(&settings_path).expect("load initial");
        assert!(!loaded.desk_peripherals_hidden());

        loaded.set_desk_peripherals_hidden(true);
        assert!(loaded.desk_peripherals_hidden());
        save_settings_to_path(&settings_path, &loaded).expect("save pure true");

        let raw_true: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&settings_path).unwrap()).unwrap();
        assert_eq!(raw_true["deskPeripheralsHidden"], json!(true));
        assert_eq!(raw_true["unknownKeep"], json!(42));

        let mut reloaded = load_settings_from_path(&settings_path).expect("reload pure true");
        assert!(reloaded.desk_peripherals_hidden());

        reloaded.set_desk_peripherals_hidden(false);
        assert!(!reloaded.desk_peripherals_hidden());
        save_settings_to_path(&settings_path, &reloaded).expect("save pure false");

        let raw_false: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&settings_path).unwrap()).unwrap();
        assert_eq!(raw_false["deskPeripheralsHidden"], json!(false));
        assert_eq!(raw_false["unknownKeep"], json!(42));
    }

    #[test]
    fn collar_color_and_per_breed_cat_name_tags_preserve_hidden_material_and_unknown_fields() {
        use crate::breeds::CollarColor;

        let dir = tempdir().expect("create temp dir");
        let settings_path = settings_path_in(dir.path());

        let initial_json = r#"{
            "catBreed": "ragdoll",
            "collarColor": "pink",
            "catNameTags": {
                "ragdoll": {
                    "hidden": true,
                    "name": "糯米",
                    "material": "rose",
                    "futureSubKey": "preserved"
                },
                "black": {
                    "hidden": false,
                    "name": "煤球",
                    "material": "gold"
                }
            },
            "futureTopLevel": { "nested": [1, 2, 3] }
        }"#;
        fs::write(&settings_path, initial_json).unwrap();

        let mut settings = load_settings_from_path(&settings_path).expect("load fixture");
        assert_eq!(settings.collar_color(), CollarColor::Pink);
        assert_eq!(settings.cat_name_tag_name("ragdoll"), "糯米");
        assert_eq!(settings.visible_cat_name_tag("ragdoll"), None);
        assert_eq!(settings.cat_name_tag_name("black"), "煤球");
        assert_eq!(
            settings.visible_cat_name_tag("black").as_deref(),
            Some("煤球")
        );

        // Editing ragdoll's name preserves hidden=true, material="rose", futureSubKey, and black's entry!
        assert!(settings.set_cat_name_tag_name("ragdoll", "  糯米   团子  "));
        assert!(!settings.set_cat_name_tag_name("ragdoll", "糯米 团子")); // idempotent no-op
        assert_eq!(settings.cat_name_tag_name("ragdoll"), "糯米 团子");

        // Creating a new breed tag initializes hidden=false, material="silver"; empty new breed is a no-op
        assert!(!settings.set_cat_name_tag_name("siamese", "   "));
        assert!(settings.set_cat_name_tag_name("calico", " 三花喵 "));
        assert_eq!(
            settings.visible_cat_name_tag("calico").as_deref(),
            Some("三花喵")
        );

        // Changing collarColor updates extra losslessly
        settings.set_collar_color(CollarColor::Blue);
        assert_eq!(settings.collar_color(), CollarColor::Blue);

        save_settings_to_path(&settings_path, &settings).expect("save mutated settings");
        let saved: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&settings_path).unwrap()).unwrap();

        assert_eq!(saved["collarColor"], json!("blue"));
        assert_eq!(saved["catNameTags"]["ragdoll"]["hidden"], json!(true));
        assert_eq!(saved["catNameTags"]["ragdoll"]["name"], json!("糯米 团子"));
        assert_eq!(saved["catNameTags"]["ragdoll"]["material"], json!("rose"));
        assert_eq!(
            saved["catNameTags"]["ragdoll"]["futureSubKey"],
            json!("preserved")
        );
        assert_eq!(saved["catNameTags"]["black"]["name"], json!("煤球"));
        assert_eq!(saved["catNameTags"]["black"]["material"], json!("gold"));
        assert_eq!(saved["catNameTags"]["calico"]["hidden"], json!(false));
        assert_eq!(saved["catNameTags"]["calico"]["name"], json!("三花喵"));
        assert_eq!(saved["catNameTags"]["calico"]["material"], json!("silver"));
        assert!(saved["catNameTags"].get("siamese").is_none());
        assert_eq!(saved["futureTopLevel"], json!({ "nested": [1, 2, 3] }));
    }

    #[test]
    fn hover_fade_mode_and_autostart_round_trip_in_extra_losslessly() {
        let dir = tempdir().expect("create temp dir");
        let settings_path = settings_path_in(dir.path());

        let defaults = ProfileSettings::default();
        assert!(!defaults.hover_fade_enabled());
        assert!(!defaults.autostart_enabled());

        fs::write(
            &settings_path,
            r#"{"hoverFadeMode": "fade", "autostart": true, "customFlag": 42}"#,
        )
        .unwrap();
        let mut loaded = load_settings_from_path(&settings_path).expect("load hover/autostart");
        assert!(loaded.hover_fade_enabled());
        assert!(loaded.autostart_enabled());

        loaded.set_hover_fade_enabled(false);
        loaded.set_autostart_enabled(false);
        assert!(!loaded.hover_fade_enabled());
        assert!(!loaded.autostart_enabled());
        save_settings_to_path(&settings_path, &loaded).expect("save disabled");

        let saved_off: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&settings_path).unwrap()).unwrap();
        assert_eq!(saved_off["hoverFadeMode"], json!("off"));
        assert_eq!(saved_off["autostart"], json!(false));
        assert_eq!(saved_off["customFlag"], json!(42));

        loaded.set_hover_fade_enabled(true);
        loaded.set_autostart_enabled(true);
        save_settings_to_path(&settings_path, &loaded).expect("save enabled");

        let saved_on: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&settings_path).unwrap()).unwrap();
        assert_eq!(
            saved_on["hoverFadeMode"],
            json!("locked"),
            "set_hover_fade_enabled(true) must persist official KuroCat value \"locked\""
        );

        let reloaded = load_settings_from_path(&settings_path).expect("reload enabled");
        assert!(reloaded.hover_fade_enabled());
        assert!(reloaded.autostart_enabled());
        assert_eq!(reloaded.extra.get("customFlag"), Some(&json!(42)));

        for accepted in ["on", "fade", "ctrl", "locked"] {
            let mut s = ProfileSettings::default();
            s.extra
                .insert(EXTRA_KEY_HOVER_FADE_MODE.to_string(), json!(accepted));
            assert!(
                s.hover_fade_enabled(),
                "hover_fade_enabled() must accept {accepted:?}"
            );
        }
    }

    #[test]
    fn xdg_autostart_creates_and_removes_desktop_entry_atomically_in_injected_config_dir() {
        assert_eq!(
            resolve_autostart_desktop_path_from_env(Some("/custom/xdg"), Some("/home/pigsy")),
            Some(PathBuf::from(
                "/custom/xdg/autostart/org.kurocat.wayland.desktop"
            ))
        );
        assert_eq!(
            resolve_autostart_desktop_path_from_env(Some("   "), Some("/home/pigsy")),
            Some(PathBuf::from(
                "/home/pigsy/.config/autostart/org.kurocat.wayland.desktop"
            ))
        );
        assert_eq!(resolve_autostart_desktop_path_from_env(None, None), None);

        let dir = tempdir().expect("temp xdg config dir");
        let autostart_dir = dir.path().join("autostart");
        fs::create_dir_all(&autostart_dir).unwrap();
        let sibling_entry = autostart_dir.join("org.example.other.desktop");
        fs::write(&sibling_entry, "[Desktop Entry]\nName=Other\n").unwrap();

        let exec_with_space = Path::new("/opt/kuro cat/kurocat-wayland");
        let created_path =
            sync_xdg_autostart_in(dir.path(), true, exec_with_space).expect("create autostart");
        assert_eq!(
            created_path,
            autostart_dir.join(AUTOSTART_DESKTOP_FILE_NAME)
        );
        assert!(created_path.exists(), "desktop entry should exist");

        let content = fs::read_to_string(&created_path).unwrap();
        assert!(content.contains("[Desktop Entry]"));
        assert!(content.contains("Type=Application"));
        assert!(content.contains("Exec=\"/opt/kuro cat/kurocat-wayland\""));
        assert!(content.contains("Icon=org.kurocat.wayland"));
        assert!(!content.contains("input-keyboard"));
        assert!(!content.contains("--panel"));
        assert!(content.contains("X-GNOME-Autostart-enabled=true"));

        for entry in fs::read_dir(&autostart_dir).unwrap() {
            let name = entry.unwrap().file_name().into_string().unwrap();
            assert!(!name.ends_with(".tmp"), "leftover temp file: {name}");
        }

        // Strip trailing Linux `/proc/self/exe` `" (deleted)"` suffix after in-place binary upgrade
        let upgraded_exec = Path::new("/usr/bin/kurocat-wayland (deleted)");
        sync_xdg_autostart_in(dir.path(), true, upgraded_exec).expect("create upgraded autostart");
        let upgraded_content = fs::read_to_string(&created_path).unwrap();
        assert!(
            upgraded_content.contains("Exec=/usr/bin/kurocat-wayland\n"),
            "expected stripped Exec=, got:\n{upgraded_content}"
        );
        assert!(!upgraded_content.contains("(deleted)"));

        let upgraded_spaced = Path::new("/opt/kuro cat/kurocat-wayland (deleted)");
        sync_xdg_autostart_in(dir.path(), true, upgraded_spaced)
            .expect("create upgraded spaced autostart");
        let upgraded_spaced_content = fs::read_to_string(&created_path).unwrap();
        assert!(
            upgraded_spaced_content.contains("Exec=\"/opt/kuro cat/kurocat-wayland\"\n"),
            "expected stripped quoted Exec=, got:\n{upgraded_spaced_content}"
        );

        // Disable removes org.kurocat.wayland.desktop cleanly and is idempotent while leaving sibling intact
        sync_xdg_autostart_in(dir.path(), false, exec_with_space).expect("remove autostart");
        assert!(!created_path.exists());
        sync_xdg_autostart_in(dir.path(), false, exec_with_space)
            .expect("idempotent second remove");
        assert!(
            sibling_entry.exists(),
            "unrelated user autostart entry must never be touched"
        );
    }

    #[test]
    fn xdg_autostart_cleans_up_legacy_com_kurocat_pet_desktop_only_when_exec_targets_kurocat_wayland(
    ) {
        let dir = tempdir().expect("temp xdg config dir");
        let autostart_dir = dir.path().join("autostart");
        fs::create_dir_all(&autostart_dir).unwrap();
        let legacy_path = autostart_dir.join(LEGACY_AUTOSTART_DESKTOP_FILE_NAME);
        let new_path = autostart_dir.join(AUTOSTART_DESKTOP_FILE_NAME);
        let exec_bin = Path::new("/usr/bin/kurocat-wayland");

        // 1. Legacy entry pointing to `kurocat-wayland` (bare, full path, quoted path, env wrapper)
        // is cleaned up on both enable (`true`) and disable (`false`).
        let legacy_wayland_cases = [
            "[Desktop Entry]\nType=Application\nName=KuroCat Wayland\nExec=kurocat-wayland\n",
            "[Desktop Entry]\nType=Application\nExec=/usr/bin/kurocat-wayland\n",
            "[Desktop Entry]\nType=Application\nExec=\"/usr/bin/kurocat-wayland\"\n",
            "[Desktop Entry]\nType=Application\nExec=\"/opt/kuro cat/kurocat-wayland\" --profile cat2\n",
            "[Desktop Entry]\nType=Application\nExec=env WAYLAND_DISPLAY=wayland-1 /usr/bin/kurocat-wayland\n",
        ];

        for (idx, legacy_body) in legacy_wayland_cases.iter().enumerate() {
            fs::write(&legacy_path, legacy_body).unwrap();
            let enable = idx % 2 == 0;
            sync_xdg_autostart_in(dir.path(), enable, exec_bin)
                .expect("sync autostart while migrating legacy kurocat-wayland entry");
            assert!(
                !legacy_path.exists(),
                "legacy kurocat-wayland autostart entry should be removed for case #{idx}:\n{legacy_body}"
            );
            assert_eq!(new_path.exists(), enable);
        }

        // 2. Official KuroCat `com.kurocat.pet.desktop` entries MUST remain 100% untouched
        // byte-for-byte across both enable and disable syncs (even if an argument mentions kurocat-wayland).
        let official_cases = [
            "[Desktop Entry]\nType=Application\nName=KuroCat\nExec=/usr/bin/kurocat-pet\n",
            "[Desktop Entry]\nType=Application\nName=KuroCat\nExec=kurocat-pet\n",
            "[Desktop Entry]\nType=Application\nName=KuroCat\nExec=\"/usr/bin/kurocat-pet\" --autostart\n",
            "[Desktop Entry]\nType=Application\nName=KuroCat\nExec=kurocat\n",
            "[Desktop Entry]\nType=Application\nName=KuroCat\nExec=/home/user/Apps/KuroCat_0.3.0_amd64.AppImage\n",
            "[Desktop Entry]\nType=Application\nName=KuroCat\nExec=/home/user/kurocat-wayland/kurocat-pet --tag kurocat-wayland\n",
            "[Desktop Entry]\nType=Application\nName=KuroCat\n",
        ];

        for official_body in official_cases {
            fs::write(&legacy_path, official_body).unwrap();

            sync_xdg_autostart_in(dir.path(), true, exec_bin)
                .expect("enable org.kurocat.wayland.desktop alongside official KuroCat");
            assert!(new_path.exists());
            assert!(
                legacy_path.exists(),
                "official KuroCat autostart entry must never be deleted:\n{official_body}"
            );
            assert_eq!(
                fs::read_to_string(&legacy_path).unwrap(),
                official_body,
                "official KuroCat autostart entry must remain byte-for-byte identical"
            );

            sync_xdg_autostart_in(dir.path(), false, exec_bin)
                .expect("disable org.kurocat.wayland.desktop alongside official KuroCat");
            assert!(!new_path.exists());
            assert!(
                legacy_path.exists(),
                "official KuroCat autostart entry must survive disabling kurocat-wayland:\n{official_body}"
            );
            assert_eq!(
                fs::read_to_string(&legacy_path).unwrap(),
                official_body,
                "official KuroCat autostart entry must remain byte-for-byte identical after disable"
            );
        }
    }

    #[test]
    fn keyboard_orientation_tail_key_mode_ids_and_name_tag_material_roundtrip_losslessly() {
        let dir = tempdir().expect("temp profile dir");
        let settings_path = settings_path_in(dir.path());

        // 1. Defaults: keyboardOrientation = "cat", tailKeyMode = "smart",
        // tailKeyIds = ["enter", "space", "backspace", "esc"], material = Silver
        let defaults = ProfileSettings::default();
        assert_eq!(
            defaults.keyboard_orientation_mode(),
            KeyboardOrientation::Cat
        );
        assert_eq!(defaults.tail_key_mode(), TailKeyMode::Smart);
        assert_eq!(
            defaults.tail_key_ids(),
            vec!["enter", "space", "backspace", "esc"]
        );
        assert_eq!(
            defaults.cat_name_tag_material("black"),
            NameTagMaterial::Silver
        );

        // 2. Load official profile with custom tailKeyMode/tailKeyIds, rose material, and unknown extra fields
        let raw = json!({
            "catBreed": "calico",
            "keyboardOrientation": "cat",
            "tailKeyMode": "custom",
            "tailKeyIds": ["enter", "space", "bs", "esc"],
            "catNameTags": {
                "calico": {
                    "hidden": false,
                    "name": "花卷",
                    "material": "rose"
                }
            },
            "wardrobePreview": { "slot": "headTop" }
        });
        fs::write(&settings_path, serde_json::to_string_pretty(&raw).unwrap()).unwrap();

        let mut loaded = load_settings_from_path(&settings_path).expect("load settings");
        assert_eq!(loaded.keyboard_orientation_mode(), KeyboardOrientation::Cat);
        assert_eq!(loaded.tail_key_mode(), TailKeyMode::Custom);
        assert_eq!(loaded.tail_key_ids(), vec!["enter", "space", "bs", "esc"]);
        assert_eq!(
            loaded.cat_name_tag_material("calico"),
            NameTagMaterial::Rose
        );

        // Canonical alias matching treats "bs" / "Backspace" and "Return" / "enter" equivalently
        assert_eq!(canonical_tail_key_id("bs"), "backspace");
        assert_eq!(canonical_tail_key_id("Backspace"), "backspace");
        assert_eq!(canonical_tail_key_id("Return"), "enter");
        assert_eq!(canonical_tail_key_id("Escape"), "esc");

        // Switch orientation to Viewer and tailKeyMode to Edge without clobbering tailKeyIds or unknown extra
        loaded.set_keyboard_orientation_mode(KeyboardOrientation::Viewer);
        loaded.set_tail_key_mode(TailKeyMode::Edge);
        save_settings_to_path(&settings_path, &loaded).expect("save settings");

        let reloaded = load_settings_from_path(&settings_path).expect("reload settings");
        assert_eq!(
            reloaded.keyboard_orientation_mode(),
            KeyboardOrientation::Viewer
        );
        assert_eq!(reloaded.keyboard_orientation, "viewer");
        assert_eq!(reloaded.tail_key_mode(), TailKeyMode::Edge);
        assert_eq!(reloaded.tail_key_ids(), vec!["enter", "space", "bs", "esc"]);
        assert_eq!(reloaded.extra["wardrobePreview"]["slot"], json!("headTop"));
    }

    #[test]
    fn render_mode_defaults_to_2d_and_preserves_3d_losslessly() {
        assert_eq!(RenderMode::default(), RenderMode::TwoD);
        assert_eq!(RenderMode::TwoD.as_wire_str(), "2d");
        assert_eq!(RenderMode::ThreeD.as_wire_str(), "3d");
        assert_eq!(RenderMode::from_wire_str("3d"), RenderMode::ThreeD);
        assert_eq!(RenderMode::from_wire_str(" 3D "), RenderMode::ThreeD);
        assert_eq!(RenderMode::from_wire_str("2d"), RenderMode::TwoD);
        assert_eq!(RenderMode::from_wire_str(""), RenderMode::TwoD);

        let mut blank = ProfileSettings {
            render_mode: "   ".to_string(),
            ..Default::default()
        };
        blank.normalize();
        assert_eq!(blank.render_mode, "2d");
        assert_eq!(blank.render_mode_enum(), RenderMode::TwoD);

        blank.set_render_mode_enum(RenderMode::ThreeD);
        assert_eq!(blank.render_mode, "3d");
        assert_eq!(blank.render_mode_enum(), RenderMode::ThreeD);

        let encoded = serde_json::to_value(&blank).expect("serialize ProfileSettings");
        assert_eq!(encoded["renderMode"], json!("3d"));
        let decoded: ProfileSettings =
            serde_json::from_value(encoded).expect("deserialize ProfileSettings");
        assert_eq!(decoded.render_mode, "3d");
        assert_eq!(decoded.render_mode_enum(), RenderMode::ThreeD);
    }

    #[test]
    fn plush_fur_3d_defaults_to_true_and_round_trips_losslessly_in_extra() {
        let dir = tempdir().expect("create temp dir");
        let settings_path = settings_path_in(dir.path());

        let raw = json!({
            "catBreed": "gray",
            "renderMode": "3d",
            "unknownUpstreamField": { "nested": [1, 2, 3], "active": true }
        });
        fs::write(&settings_path, serde_json::to_string_pretty(&raw).unwrap()).unwrap();

        let mut loaded = load_settings_from_path(&settings_path).expect("load settings");
        assert!(
            loaded.plush_fur_3d_enabled(),
            "plushFur3d must default to true when omitted"
        );

        loaded.set_plush_fur_3d_enabled(false);
        assert!(!loaded.plush_fur_3d_enabled());
        save_settings_to_path(&settings_path, &loaded).expect("save disabled plushFur3d");

        let reloaded_off = load_settings_from_path(&settings_path).expect("reload disabled");
        assert!(!reloaded_off.plush_fur_3d_enabled());
        assert_eq!(reloaded_off.extra.get("plushFur3d"), Some(&json!(false)));
        assert_eq!(
            reloaded_off.extra.get("unknownUpstreamField"),
            Some(&json!({ "nested": [1, 2, 3], "active": true }))
        );

        let mut reenabled = reloaded_off;
        reenabled.set_plush_fur_3d_enabled(true);
        save_settings_to_path(&settings_path, &reenabled).expect("save re-enabled plushFur3d");

        let reloaded_on = load_settings_from_path(&settings_path).expect("reload enabled");
        assert!(reloaded_on.plush_fur_3d_enabled());
        assert_eq!(reloaded_on.extra.get("plushFur3d"), Some(&json!(true)));
        assert_eq!(
            reloaded_on.extra.get("unknownUpstreamField"),
            Some(&json!({ "nested": [1, 2, 3], "active": true }))
        );
    }
}
