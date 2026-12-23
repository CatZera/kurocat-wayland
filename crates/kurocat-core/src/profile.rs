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

use crate::breeds::DEFAULT_BREED_ID;

pub const SETTINGS_FILE_NAME: &str = "settings.json";
pub const CLIENT_UID_FILE_NAME: &str = ".client-uid";

/// Phase 2 profile files that Phase 1 must never read, modify, or delete (ADR 0002).
pub const UNTOUCHED_PHASE2_FILES: &[&str] = &[
    "wardrobe.json",
    "fishing.json",
    "aquarium.json",
    "knitting.json",
    "companion_memory.json",
];

pub const SCALE_MIN: f64 = 0.4;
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

fn default_companion_mode() -> String {
    "clingy".to_string()
}

fn default_companion_bubble_style() -> String {
    "text".to_string()
}

/// Clamp `scale` to `0.4..=2.5` (non-finite values fall back to `1.0`).
pub fn normalize_scale(raw: f64) -> f64 {
    if !raw.is_finite() {
        SCALE_DEFAULT
    } else {
        raw.clamp(SCALE_MIN, SCALE_MAX)
    }
}

/// Clamp `opacity` to `0.2..=1.0` (non-finite values fall back to `1.0`).
pub fn normalize_opacity(raw: f64) -> f64 {
    if !raw.is_finite() {
        OPACITY_DEFAULT
    } else {
        raw.clamp(OPACITY_MIN, OPACITY_MAX)
    }
}

/// Clamp `sound_volume` to `0.0..=1.0` (non-finite values fall back to `1.0`).
pub fn normalize_sound_volume(raw: f64) -> f64 {
    if !raw.is_finite() {
        SOUND_VOLUME_DEFAULT
    } else {
        raw.clamp(SOUND_VOLUME_MIN, SOUND_VOLUME_MAX)
    }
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

/// Lossless `Drop-In Profile` representation of `~/.config/kuro-cat-pet/settings.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileSettings {
    #[serde(default)]
    pub x: Option<i32>,
    #[serde(default)]
    pub y: Option<i32>,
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

/// Resolve the default `~/.config/kuro-cat-pet` directory (honoring `KUROCAT_DEV_PROFILE` if set).
pub fn default_profile_dir() -> PathBuf {
    let folder = std::env::var("KUROCAT_DEV_PROFILE")
        .ok()
        .and_then(|v| sanitize_dev_profile_suffix(&v))
        .map_or_else(
            || "kuro-cat-pet".to_string(),
            |suffix| format!("kuro-cat-pet-profile-{suffix}"),
        );

    if let Ok(home) = std::env::var("HOME") {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join(".config").join(folder);
        }
    }
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        let trimmed = xdg.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join(folder);
        }
    }
    PathBuf::from(".").join(".config").join(folder)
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

/// Validate and normalize an existing `.client-uid` string.
///
/// Accepts:
/// - Official 7-char Visit UIDs (`KC-7K9M3P2`, unambiguous alphabet) -> uppercase `KC-XXXXXXX`
/// - Official legacy 6-digit Visit UIDs (`KC-123456`) -> uppercase `KC-DDDDDD`
/// - Custom/vanity/alphanumeric UIDs (`3..=20` ASCII `[A-Za-z0-9_-]`, not starting with `anon-`
///   or a malformed `KC-` prefix) -> preserved trimmed.
pub fn normalize_client_uid(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let upper = trimmed.to_ascii_uppercase();
    if let Some(body) = upper.strip_prefix("KC-") {
        if body.len() == 7 && body.bytes().all(|b| VISIT_UID_ALPHABET.contains(&b)) {
            return Some(upper);
        }
        if body.len() == 6 && body.bytes().all(|b| b.is_ascii_digit()) {
            return Some(upper);
        }
        return None;
    }

    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("anon-") || lower.starts_with("kc-") {
        return None;
    }

    let bytes = trimmed.as_bytes();
    if (3..=20).contains(&bytes.len())
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
    {
        return Some(trimmed.to_string());
    }

    None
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
                    "name": "糯米",
                    "visible": true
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

        // Verify lower/upper opposite bounds and non-finite handling
        assert_eq!(normalize_scale(0.1), 0.4);
        assert_eq!(normalize_scale(f64::NAN), 1.0);
        assert_eq!(normalize_opacity(3.0), 1.0);
        assert_eq!(normalize_opacity(f64::INFINITY), 1.0);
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

        // 3. Existing vanity or 8-char alphanumeric UID is preserved trimmed
        fs::write(&uid_path, "  A8B9C2D3\n").unwrap();
        assert_eq!(
            load_or_create_client_uid_in(dir.path()).unwrap(),
            "A8B9C2D3"
        );

        // 4. Corrupt/empty `.client-uid` is replaced with a fresh valid UID
        fs::write(&uid_path, "   \n").unwrap();
        let repaired = load_or_create_client_uid_in(dir.path()).unwrap();
        assert!(repaired.starts_with("KC-"));
        assert_eq!(fs::read_to_string(&uid_path).unwrap(), repaired);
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
}
