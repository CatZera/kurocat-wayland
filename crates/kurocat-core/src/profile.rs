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

/// Official `settings.json` extra key controlling hover-fade dimming (`"off"` / `"on"`).
pub const EXTRA_KEY_HOVER_FADE_MODE: &str = "hoverFadeMode";

/// Official `settings.json` extra key controlling login autostart (`bool`).
pub const EXTRA_KEY_AUTOSTART: &str = "autostart";

/// Standard XDG autostart desktop entry filename inside `<XDG_CONFIG_HOME or ~/.config>/autostart/`.
pub const AUTOSTART_DESKTOP_FILE_NAME: &str = "com.kurocat.pet.desktop";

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

    /// Persist `hoverFadeMode` (`"on"` or `"off"`) in `self.extra`.
    pub fn set_hover_fade_enabled(&mut self, enabled: bool) {
        let val = if enabled { "on" } else { "off" };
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

/// Resolve `<XDG_CONFIG_HOME or HOME/.config>/autostart/com.kurocat.pet.desktop`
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

/// Return `<config_home_dir>/autostart/com.kurocat.pet.desktop`.
pub fn autostart_desktop_path_in(config_home_dir: &Path) -> PathBuf {
    config_home_dir
        .join("autostart")
        .join(AUTOSTART_DESKTOP_FILE_NAME)
}

fn format_desktop_exec_arg(exec_path: &Path) -> String {
    let raw = exec_path.to_string_lossy();
    let trimmed = raw.trim();
    let clean = if trimmed.is_empty() {
        "/usr/bin/kurocat-wayland"
    } else {
        trimmed
    };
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
         Icon=com.kurocat.pet\n\
         Terminal=false\n\
         Type=Application\n\
         Categories=Utility;Amusement;\n\
         StartupNotify=false\n\
         StartupWMClass=org.kurocat.wayland\n\
         X-GNOME-Autostart-enabled=true\n"
    )
}

/// Atomically create or remove the XDG autostart desktop entry at an explicit `desktop_path`.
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
        })
    } else {
        match fs::remove_file(desktop_path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(source) => Err(ProfileError::Io {
                path: desktop_path.to_path_buf(),
                source,
            }),
        }
    }
}

/// Atomically create or remove `<config_home_dir>/autostart/com.kurocat.pet.desktop`.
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

        let reloaded = load_settings_from_path(&settings_path).expect("reload enabled");
        assert!(reloaded.hover_fade_enabled());
        assert!(reloaded.autostart_enabled());
        assert_eq!(reloaded.extra.get("customFlag"), Some(&json!(42)));
    }

    #[test]
    fn xdg_autostart_creates_and_removes_desktop_entry_atomically_in_injected_config_dir() {
        assert_eq!(
            resolve_autostart_desktop_path_from_env(Some("/custom/xdg"), Some("/home/pigsy")),
            Some(PathBuf::from(
                "/custom/xdg/autostart/com.kurocat.pet.desktop"
            ))
        );
        assert_eq!(
            resolve_autostart_desktop_path_from_env(Some("   "), Some("/home/pigsy")),
            Some(PathBuf::from(
                "/home/pigsy/.config/autostart/com.kurocat.pet.desktop"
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
        assert!(!content.contains("--panel"));
        assert!(content.contains("X-GNOME-Autostart-enabled=true"));

        for entry in fs::read_dir(&autostart_dir).unwrap() {
            let name = entry.unwrap().file_name().into_string().unwrap();
            assert!(!name.ends_with(".tmp"), "leftover temp file: {name}");
        }

        // Disable removes com.kurocat.pet.desktop cleanly and is idempotent while leaving sibling intact
        sync_xdg_autostart_in(dir.path(), false, exec_with_space).expect("remove autostart");
        assert!(!created_path.exists());
        sync_xdg_autostart_in(dir.path(), false, exec_with_space)
            .expect("idempotent second remove");
        assert!(
            sibling_entry.exists(),
            "unrelated user autostart entry must never be touched"
        );
    }
}
