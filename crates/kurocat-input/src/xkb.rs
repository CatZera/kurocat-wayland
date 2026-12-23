//! `xkbcommon` keymap loading, compositor XKB option discovery, and keycode translation.
//!
//! Translates raw Linux `evdev` keycodes (`evdev_code + 8`) through `xkb::State`
//! so system and compositor XKB options—such as `ctrl:nocaps` remapping `KEY_CAPSLOCK`
//! (`58`) to `Control_L`—are honored transparently for both cat animations and global
//! hotkeys (ADR 0005).

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use thiserror::Error;
use xkbcommon::xkb::{self, keysyms};

use crate::hotkey::ModifiersState;

/// Fixed offset between Linux `evdev` scan/key codes and X11/XKB keycodes.
pub const EVDEV_XKB_OFFSET: u32 = 8;

/// Errors returned when initializing an [`XkbTranslator`].
#[derive(Debug, Error)]
pub enum XkbError {
    #[error("failed to create xkbcommon context")]
    ContextCreationFailed,
    #[error(
        "failed to compile xkbcommon keymap (rules={rules:?}, model={model:?}, layout={layout:?}, variant={variant:?}, options={options:?})"
    )]
    KeymapCompilationFailed {
        rules: String,
        model: String,
        layout: String,
        variant: String,
        options: Option<String>,
    },
}

/// XKB RMLVO (Rules, Model, Layout, Variant, Options) configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct XkbConfig {
    pub rules: Option<String>,
    pub model: Option<String>,
    pub layout: Option<String>,
    pub variant: Option<String>,
    pub options: Option<String>,
}

impl XkbConfig {
    /// Construct an `XkbConfig` with only `options` set (useful for unit tests such as `"ctrl:nocaps"`).
    pub fn with_options(options: impl Into<String>) -> Self {
        Self {
            options: Some(options.into()),
            ..Self::default()
        }
    }

    /// Resolve active XKB configuration from `XKB_DEFAULT_*` environment variables,
    /// falling back best-effort to `~/.config/niri/config.kdl` (`xkb { ... }`) for any
    /// field whose corresponding `XKB_DEFAULT_*` variable is unset.
    pub fn from_env_and_compositor() -> Self {
        let env_rules = std::env::var("XKB_DEFAULT_RULES").ok();
        let env_model = std::env::var("XKB_DEFAULT_MODEL").ok();
        let env_layout = std::env::var("XKB_DEFAULT_LAYOUT").ok();
        let env_variant = std::env::var("XKB_DEFAULT_VARIANT").ok();
        let env_options = std::env::var("XKB_DEFAULT_OPTIONS").ok();

        let needs_compositor_fallback = env_rules.is_none()
            || env_model.is_none()
            || env_layout.is_none()
            || env_variant.is_none()
            || env_options.is_none();

        let compositor_cfg = if needs_compositor_fallback {
            detect_niri_xkb_config().unwrap_or_default()
        } else {
            Self::default()
        };

        Self {
            rules: env_rules.or(compositor_cfg.rules),
            model: env_model.or(compositor_cfg.model),
            layout: env_layout.or(compositor_cfg.layout),
            variant: env_variant.or(compositor_cfg.variant),
            options: env_options.or(compositor_cfg.options),
        }
    }

    /// Return a copy with non-`None` fields from `overrides` taking precedence.
    pub fn with_overrides(&self, overrides: &Self) -> Self {
        Self {
            rules: overrides.rules.clone().or_else(|| self.rules.clone()),
            model: overrides.model.clone().or_else(|| self.model.clone()),
            layout: overrides.layout.clone().or_else(|| self.layout.clone()),
            variant: overrides.variant.clone().or_else(|| self.variant.clone()),
            options: overrides.options.clone().or_else(|| self.options.clone()),
        }
    }
}

/// Canonical logical KuroCat key identifier paired with left/right typing paw classification.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ClassifiedKey {
    pub key_id: String,
    pub is_left_hand: bool,
}

/// Translated key transition output from [`XkbTranslator`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranslatedKey {
    pub keysym: xkb::Keysym,
    pub key_id: String,
    pub is_left_hand: bool,
    pub modifiers: ModifiersState,
}

/// Stateful `xkbcommon` keymap and modifier tracker.
pub struct XkbTranslator {
    keymap: xkb::Keymap,
    state: xkb::State,
    /// Tracks every depressed XKB keycode -> optional emitted `ClassifiedKey` so
    /// `xkb::State::update_key` stays strictly balanced (`1` Down matched by `1` Up even when
    /// `classify_keysym` returns `None`) and `KeyUp` always emits the exact `key_id` produced
    /// on `KeyDown` even if `Shift` or layout changed mid-press.
    depressed: HashMap<u32, Option<ClassifiedKey>>,
}

impl XkbTranslator {
    /// Compile a keymap from an explicit [`XkbConfig`] without reading ambient environment
    /// variables (hermetic and deterministic for unit tests).
    pub fn from_config(config: &XkbConfig) -> Result<Self, XkbError> {
        let context = xkb::Context::new(xkb::CONTEXT_NO_ENVIRONMENT_NAMES);
        if context.get_raw_ptr().is_null() {
            return Err(XkbError::ContextCreationFailed);
        }

        let rules = sanitize_c_field(config.rules.as_deref().unwrap_or(""));
        let model = sanitize_c_field(config.model.as_deref().unwrap_or(""));
        let layout = sanitize_c_field(config.layout.as_deref().unwrap_or(""));
        let variant = sanitize_c_field(config.variant.as_deref().unwrap_or(""));
        let options = config.options.as_deref().map(sanitize_c_field);

        let keymap = xkb::Keymap::new_from_names(
            &context,
            &rules,
            &model,
            &layout,
            &variant,
            options.clone(),
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )
        .ok_or(XkbError::KeymapCompilationFailed {
            rules,
            model,
            layout,
            variant,
            options,
        })?;

        let state = xkb::State::new(&keymap);
        Ok(Self {
            keymap,
            state,
            depressed: HashMap::new(),
        })
    }

    /// Convenience constructor compiling default rules/layout with explicit XKB `options`
    /// (for example `"ctrl:nocaps"` or `""`).
    pub fn with_options(options: &str) -> Result<Self, XkbError> {
        Self::from_config(&XkbConfig::with_options(options))
    }

    /// Load active XKB configuration from environment + compositor (`~/.config/niri/config.kdl`),
    /// applying optional `overrides` and falling back safely to default `"us"` layout if custom
    /// environment rules fail to compile.
    pub fn from_env_with_overrides(overrides: Option<&XkbConfig>) -> Result<Self, XkbError> {
        let base = XkbConfig::from_env_and_compositor();
        let merged = match overrides {
            Some(ov) => base.with_overrides(ov),
            None => base,
        };
        match Self::from_config(&merged) {
            Ok(translator) => Ok(translator),
            Err(err) => {
                tracing::warn!(
                    "falling back to default US XKB keymap after custom config failed: {err}"
                );
                Self::from_config(&XkbConfig {
                    layout: Some("us".to_string()),
                    ..XkbConfig::default()
                })
            }
        }
    }

    /// Load active XKB configuration from environment + compositor fallback.
    pub fn from_env() -> Result<Self, XkbError> {
        Self::from_env_with_overrides(None)
    }

    /// Convert a Linux `evdev` keycode into an `xkb::Keycode` (`evdev_code + 8`).
    #[inline]
    pub fn evdev_to_xkb_keycode(evdev_code: u16) -> xkb::Keycode {
        xkb::Keycode::new(u32::from(evdev_code) + EVDEV_XKB_OFFSET)
    }

    /// Inspect the single `xkb::Keysym` produced by `evdev_code` in the current `xkb::State`
    /// without mutating depressed key state.
    pub fn keysym_for_evdev(&self, evdev_code: u16) -> xkb::Keysym {
        let keycode = Self::evdev_to_xkb_keycode(evdev_code);
        self.state.key_get_one_sym(keycode)
    }

    /// Current active modifier snapshot (`ctrl`, `alt`, `shift`, `super_key`) in `xkb::State`.
    pub fn modifiers(&self) -> ModifiersState {
        let mask = xkb::STATE_MODS_DEPRESSED | xkb::STATE_MODS_LATCHED;
        ModifiersState {
            ctrl: self.state.mod_name_is_active(xkb::MOD_NAME_CTRL, mask),
            alt: self.state.mod_name_is_active(xkb::MOD_NAME_ALT, mask),
            shift: self.state.mod_name_is_active(xkb::MOD_NAME_SHIFT, mask),
            super_key: self.state.mod_name_is_active(xkb::MOD_NAME_LOGO, mask),
        }
    }

    /// Process a physical key press (`evdev` value `1`), updating `xkb::State` modifiers
    /// and returning the translated logical KuroCat key.
    ///
    /// Duplicate presses while the same keycode is already depressed are ignored so
    /// `libxkbcommon`'s internal per-key press counter never drifts.
    pub fn key_down(&mut self, evdev_code: u16) -> Option<TranslatedKey> {
        let keycode = Self::evdev_to_xkb_keycode(evdev_code);
        let raw_code = keycode.raw();
        if self.depressed.contains_key(&raw_code) {
            return None;
        }

        // Per xkbcommon convention, query keysym BEFORE updating state with the new key press.
        let keysym = self.state.key_get_one_sym(keycode);
        let pre_press_mods = self.modifiers();
        let classified = self.classify_keycode_sym(keycode, keysym, pre_press_mods.shift);

        self.state.update_key(keycode, xkb::KeyDirection::Down);
        self.depressed.insert(raw_code, classified.clone());
        let post_mods = self.modifiers();

        let classified = classified?;
        Some(TranslatedKey {
            keysym,
            key_id: classified.key_id,
            is_left_hand: classified.is_left_hand,
            modifiers: post_mods,
        })
    }

    /// Process a physical key release (`evdev` value `0`), updating `xkb::State` modifiers
    /// and returning the matching logical key that was recorded on [`Self::key_down`].
    pub fn key_up(&mut self, evdev_code: u16) -> Option<TranslatedKey> {
        let keycode = Self::evdev_to_xkb_keycode(evdev_code);
        let raw_code = keycode.raw();
        let previous = self.depressed.remove(&raw_code)?;

        let keysym = self.state.key_get_one_sym(keycode);
        self.state.update_key(keycode, xkb::KeyDirection::Up);
        let post_mods = self.modifiers();

        let previous = previous?;
        Some(TranslatedKey {
            keysym,
            key_id: previous.key_id,
            is_left_hand: previous.is_left_hand,
            modifiers: post_mods,
        })
    }

    fn classify_keycode_sym(
        &self,
        keycode: xkb::Keycode,
        effective_sym: xkb::Keysym,
        shift_active: bool,
    ) -> Option<ClassifiedKey> {
        // When Shift is held, number/punctuation keys produce shifted symbols (e.g. `1` -> `!`,
        // `7` -> `&`, `-` -> `_`). If `effective_sym` is not itself an ASCII letter or digit,
        // prefer the active layout's unshifted level-0 symbol when it is a canonical keycap
        // so `Alt+Shift+1` resolves cleanly to `"1"` across keyboard layouts.
        if shift_active && !is_ascii_alphanumeric_keysym(effective_sym) {
            let layout = self.state.key_get_layout(keycode);
            if layout != xkb::LAYOUT_INVALID {
                if let Some(&base_sym) = self
                    .keymap
                    .key_get_syms_by_level(keycode, layout, 0)
                    .first()
                {
                    if is_ascii_alphanumeric_keysym(base_sym)
                        || is_unshifted_punctuation_keysym(base_sym)
                    {
                        if let Some(classified) = classify_keysym(base_sym) {
                            return Some(classified);
                        }
                    }
                }
            }
        }

        classify_keysym(effective_sym)
    }
}

fn sanitize_c_field(raw: &str) -> String {
    raw.chars().filter(|&c| c != '\0').collect()
}

fn is_ascii_alphanumeric_keysym(sym: xkb::Keysym) -> bool {
    let raw = sym.raw();
    matches!(raw, 0x0030..=0x0039 | 0x0041..=0x005a | 0x0061..=0x007a)
}

fn is_unshifted_punctuation_keysym(sym: xkb::Keysym) -> bool {
    matches!(
        sym.raw(),
        keysyms::KEY_minus
            | keysyms::KEY_equal
            | keysyms::KEY_bracketleft
            | keysyms::KEY_bracketright
            | keysyms::KEY_backslash
            | keysyms::KEY_semicolon
            | keysyms::KEY_apostrophe
            | keysyms::KEY_comma
            | keysyms::KEY_period
            | keysyms::KEY_slash
            | keysyms::KEY_grave
    )
}

/// Pure helper mapping an `xkb::Keysym` to a canonical KuroCat `key_id` and left/right
/// typing paw side (`true` = left paw, `false` = right paw).
pub fn classify_keysym(keysym: xkb::Keysym) -> Option<ClassifiedKey> {
    let raw = keysym.raw();
    if raw == keysyms::KEY_NoSymbol {
        return None;
    }

    // ASCII letters A..Z / a..z -> lowercase "a".."z"
    if (0x0041..=0x005a).contains(&raw) || (0x0061..=0x007a).contains(&raw) {
        let lower = (raw as u8).to_ascii_lowercase();
        let ch = lower as char;
        let is_left_hand = matches!(
            ch,
            'q' | 'w' | 'e' | 'r' | 't' | 'a' | 's' | 'd' | 'f' | 'g' | 'z' | 'x' | 'c' | 'v' | 'b'
        );
        return Some(ClassifiedKey {
            key_id: ch.to_string(),
            is_left_hand,
        });
    }

    // Top-row ASCII digits 0..9
    if (0x0030..=0x0039).contains(&raw) {
        let ch = (raw as u8) as char;
        let is_left_hand = matches!(ch, '1' | '2' | '3' | '4' | '5');
        return Some(ClassifiedKey {
            key_id: ch.to_string(),
            is_left_hand,
        });
    }

    // Numpad digits KP_0..KP_9 -> "0".."9" (right hand)
    if (keysyms::KEY_KP_0..=keysyms::KEY_KP_9).contains(&raw) {
        let digit = (raw - keysyms::KEY_KP_0) as u8;
        return Some(ClassifiedKey {
            key_id: ((b'0' + digit) as char).to_string(),
            is_left_hand: false,
        });
    }

    // Function keys F1..F24 -> "f1".."f24"
    if (keysyms::KEY_F1..=keysyms::KEY_F24).contains(&raw) {
        let idx = raw - keysyms::KEY_F1 + 1;
        return Some(ClassifiedKey {
            key_id: format!("f{idx}"),
            is_left_hand: idx <= 5,
        });
    }

    let (id, is_left_hand) = match raw {
        // Modifiers
        keysyms::KEY_Control_L => ("ctrl", true),
        keysyms::KEY_Control_R => ("ctrl", false),
        keysyms::KEY_Shift_L => ("shift", true),
        keysyms::KEY_Shift_R => ("shift", false),
        keysyms::KEY_Alt_L | keysyms::KEY_Meta_L => ("alt", true),
        keysyms::KEY_Alt_R
        | keysyms::KEY_Meta_R
        | keysyms::KEY_ISO_Level3_Shift
        | keysyms::KEY_Mode_switch => ("alt", false),
        keysyms::KEY_Super_L | keysyms::KEY_Hyper_L => ("super", true),
        keysyms::KEY_Super_R | keysyms::KEY_Hyper_R => ("super", false),
        keysyms::KEY_Caps_Lock | keysyms::KEY_Shift_Lock => ("caps", true),

        // Core editing & whitespace keys
        keysyms::KEY_space | keysyms::KEY_KP_Space => ("space", true),
        keysyms::KEY_Return | keysyms::KEY_KP_Enter | keysyms::KEY_ISO_Enter => ("enter", false),
        keysyms::KEY_Escape => ("esc", true),
        keysyms::KEY_Tab | keysyms::KEY_ISO_Left_Tab | keysyms::KEY_KP_Tab => ("tab", true),
        keysyms::KEY_BackSpace => ("backspace", false),
        keysyms::KEY_Delete | keysyms::KEY_KP_Delete => ("delete", false),
        keysyms::KEY_Insert | keysyms::KEY_KP_Insert => ("insert", false),

        // Navigation & arrow keys
        keysyms::KEY_Left | keysyms::KEY_KP_Left => ("left", false),
        keysyms::KEY_Right | keysyms::KEY_KP_Right => ("right", false),
        keysyms::KEY_Up | keysyms::KEY_KP_Up => ("up", false),
        keysyms::KEY_Down | keysyms::KEY_KP_Down => ("down", false),
        keysyms::KEY_Home | keysyms::KEY_KP_Home => ("home", false),
        keysyms::KEY_End | keysyms::KEY_KP_End => ("end", false),
        keysyms::KEY_Page_Up | keysyms::KEY_KP_Page_Up => ("pageup", false),
        keysyms::KEY_Page_Down | keysyms::KEY_KP_Page_Down => ("pagedown", false),

        // Shifted US number-row symbols when classified standalone
        keysyms::KEY_exclam => ("1", true),
        keysyms::KEY_at => ("2", true),
        keysyms::KEY_numbersign => ("3", true),
        keysyms::KEY_dollar => ("4", true),
        keysyms::KEY_percent => ("5", true),
        keysyms::KEY_asciicircum => ("6", false),
        keysyms::KEY_ampersand => ("7", false),
        keysyms::KEY_asterisk => ("8", false),
        keysyms::KEY_parenleft => ("9", false),
        keysyms::KEY_parenright => ("0", false),

        // Punctuation & numpad operators
        keysyms::KEY_grave | keysyms::KEY_asciitilde => ("grave", true),
        keysyms::KEY_minus | keysyms::KEY_underscore | keysyms::KEY_KP_Subtract => ("minus", false),
        keysyms::KEY_equal | keysyms::KEY_plus | keysyms::KEY_KP_Add | keysyms::KEY_KP_Equal => {
            ("equal", false)
        }
        keysyms::KEY_bracketleft | keysyms::KEY_braceleft => ("bracketleft", false),
        keysyms::KEY_bracketright | keysyms::KEY_braceright => ("bracketright", false),
        keysyms::KEY_backslash | keysyms::KEY_bar => ("backslash", false),
        keysyms::KEY_semicolon | keysyms::KEY_colon => ("semicolon", false),
        keysyms::KEY_apostrophe | keysyms::KEY_quotedbl => ("quote", false),
        keysyms::KEY_comma | keysyms::KEY_less => ("comma", false),
        keysyms::KEY_period | keysyms::KEY_greater | keysyms::KEY_KP_Decimal => ("period", false),
        keysyms::KEY_slash | keysyms::KEY_question | keysyms::KEY_KP_Divide => ("slash", false),
        keysyms::KEY_KP_Multiply => ("kp_multiply", false),

        // Lock & system keys
        keysyms::KEY_Num_Lock => ("numlock", false),
        keysyms::KEY_Scroll_Lock => ("scrolllock", false),
        keysyms::KEY_Print => ("print", false),
        keysyms::KEY_Pause => ("pause", false),
        keysyms::KEY_Menu => ("menu", false),

        _ => {
            let name = xkb::keysym_get_name(keysym);
            let trimmed = name.trim();
            if trimmed.is_empty() {
                return None;
            }
            return Some(ClassifiedKey {
                key_id: trimmed.to_ascii_lowercase(),
                is_left_hand: false,
            });
        }
    };

    Some(ClassifiedKey {
        key_id: id.to_string(),
        is_left_hand,
    })
}

/// Locate and parse `~/.config/niri/config.kdl` (or `$XDG_CONFIG_HOME/niri/config.kdl`)
/// best-effort for `xkb { ... }` settings.
pub fn detect_niri_xkb_config() -> Option<XkbConfig> {
    for candidate in niri_config_candidates() {
        if let Ok(contents) = fs::read_to_string(&candidate) {
            let parsed = parse_niri_xkb_config(&contents);
            if parsed != XkbConfig::default() {
                return Some(parsed);
            }
        }
    }
    None
}

fn niri_config_candidates() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        let trimmed = xdg.trim();
        if !trimmed.is_empty() {
            paths.push(PathBuf::from(trimmed).join("niri").join("config.kdl"));
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            let candidate = Path::new(trimmed)
                .join(".config")
                .join("niri")
                .join("config.kdl");
            if !paths.contains(&candidate) {
                paths.push(candidate);
            }
        }
    }
    paths
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum KdlToken {
    Ident(String),
    Str(String),
    LBrace,
    RBrace,
    SlashDash,
    Sep,
}

/// Best-effort KDL extractor for Niri's `xkb { rules/model/layout/variant/options "..." }` block.
///
/// Honors `//` line comments, nested `/* ... */` block comments, KDL `/-` slashdash node/block
/// comments, escaped double-quoted strings, and `r#"..."#` raw strings.
pub fn parse_niri_xkb_config(kdl_source: &str) -> XkbConfig {
    let raw_tokens = tokenize_kdl(kdl_source);
    let tokens = strip_slashdash_tokens(&raw_tokens);

    let mut cfg = XkbConfig::default();
    let mut depth: usize = 0;
    let mut active_xkb_depth: Option<usize> = None;
    let mut idx = 0;

    while idx < tokens.len() {
        match &tokens[idx] {
            KdlToken::LBrace => {
                depth += 1;
                idx += 1;
            }
            KdlToken::RBrace => {
                if active_xkb_depth == Some(depth) {
                    active_xkb_depth = None;
                }
                depth = depth.saturating_sub(1);
                idx += 1;
            }
            KdlToken::Sep | KdlToken::SlashDash => {
                idx += 1;
            }
            KdlToken::Ident(name) if active_xkb_depth.is_none() && name == "xkb" => {
                // Check if `xkb` opens a `{ ... }` block on this node
                let mut lookahead = idx + 1;
                while lookahead < tokens.len()
                    && !matches!(tokens[lookahead], KdlToken::Sep | KdlToken::RBrace)
                {
                    if matches!(tokens[lookahead], KdlToken::LBrace) {
                        depth += 1;
                        active_xkb_depth = Some(depth);
                        idx = lookahead + 1;
                        break;
                    }
                    lookahead += 1;
                }
                if active_xkb_depth.is_none() {
                    idx += 1;
                }
            }
            KdlToken::Ident(field) if active_xkb_depth == Some(depth) => {
                let target = match field.as_str() {
                    "rules" => Some(&mut cfg.rules),
                    "model" => Some(&mut cfg.model),
                    "layout" => Some(&mut cfg.layout),
                    "variant" => Some(&mut cfg.variant),
                    "options" => Some(&mut cfg.options),
                    _ => None,
                };
                if let Some(slot) = target {
                    if let Some(KdlToken::Str(val) | KdlToken::Ident(val)) = tokens.get(idx + 1) {
                        *slot = Some(val.clone());
                        idx += 2;
                        continue;
                    }
                }
                idx += 1;
            }
            _ => {
                idx += 1;
            }
        }
    }

    cfg
}

fn tokenize_kdl(src: &str) -> Vec<KdlToken> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut out = Vec::new();
    let mut i = 0;

    while i < len {
        let b = bytes[i];
        // Line break or semicolon separates KDL nodes
        if b == b'\n' || b == b'\r' || b == b';' {
            if !matches!(out.last(), Some(KdlToken::Sep)) {
                out.push(KdlToken::Sep);
            }
            i += 1;
            continue;
        }
        // Horizontal whitespace
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // Comments & `/-` slashdash
        if b == b'/' && i + 1 < len {
            match bytes[i + 1] {
                b'/' => {
                    i += 2;
                    while i < len && bytes[i] != b'\n' {
                        i += 1;
                    }
                    continue;
                }
                b'*' => {
                    i += 2;
                    let mut comment_depth = 1usize;
                    while i < len && comment_depth > 0 {
                        if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                            comment_depth += 1;
                            i += 2;
                        } else if i + 1 < len && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                            comment_depth -= 1;
                            i += 2;
                        } else {
                            i += 1;
                        }
                    }
                    continue;
                }
                b'-' => {
                    out.push(KdlToken::SlashDash);
                    i += 2;
                    continue;
                }
                _ => {}
            }
        }

        if b == b'{' {
            out.push(KdlToken::LBrace);
            i += 1;
            continue;
        }
        if b == b'}' {
            out.push(KdlToken::RBrace);
            i += 1;
            continue;
        }

        // KDL raw string: r"..." or r#"..."#
        if b == b'r' && i + 1 < len && (bytes[i + 1] == b'"' || bytes[i + 1] == b'#') {
            let mut hashes = 0usize;
            let mut j = i + 1;
            while j < len && bytes[j] == b'#' {
                hashes += 1;
                j += 1;
            }
            if j < len && bytes[j] == b'"' {
                j += 1;
                let start = j;
                let mut end = len;
                while j < len {
                    if bytes[j] == b'"'
                        && j + hashes < len
                        && bytes[j + 1..=j + hashes].iter().all(|&c| c == b'#')
                    {
                        end = j;
                        j += 1 + hashes;
                        break;
                    }
                    j += 1;
                }
                let s = String::from_utf8_lossy(&bytes[start..end]).into_owned();
                out.push(KdlToken::Str(s));
                i = j;
                continue;
            }
        }

        // Double-quoted string
        if b == b'"' {
            i += 1;
            let mut buf = String::new();
            while i < len && bytes[i] != b'"' {
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 1;
                    let esc = match bytes[i] {
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'\\' => '\\',
                        b'"' => '"',
                        other => other as char,
                    };
                    buf.push(esc);
                    i += 1;
                } else {
                    let ch = src[i..].chars().next().unwrap_or('\0');
                    buf.push(ch);
                    i += ch.len_utf8();
                }
            }
            if i < len && bytes[i] == b'"' {
                i += 1;
            }
            out.push(KdlToken::Str(buf));
            continue;
        }

        // Bare identifier / literal token
        let start = i;
        while i < len
            && !bytes[i].is_ascii_whitespace()
            && !matches!(bytes[i], b'{' | b'}' | b';' | b'"')
        {
            if bytes[i] == b'/' && i + 1 < len && matches!(bytes[i + 1], b'/' | b'*') {
                break;
            }
            i += 1;
        }
        if i > start {
            let ident = String::from_utf8_lossy(&bytes[start..i]).into_owned();
            out.push(KdlToken::Ident(ident));
        } else {
            i += 1;
        }
    }

    out
}

fn strip_slashdash_tokens(tokens: &[KdlToken]) -> Vec<KdlToken> {
    let mut out = Vec::with_capacity(tokens.len());
    let mut i = 0;

    while i < tokens.len() {
        if tokens[i] != KdlToken::SlashDash {
            out.push(tokens[i].clone());
            i += 1;
            continue;
        }

        let at_node_start = matches!(
            out.last(),
            None | Some(KdlToken::Sep) | Some(KdlToken::LBrace) | Some(KdlToken::RBrace)
        );
        i += 1;
        while i < tokens.len() && tokens[i] == KdlToken::Sep {
            i += 1;
        }

        if at_node_start {
            // Skip entire node including any `{ ... }` children block attached to it
            let mut brace_depth = 0usize;
            while i < tokens.len() {
                match tokens[i] {
                    KdlToken::LBrace => {
                        brace_depth += 1;
                        i += 1;
                    }
                    KdlToken::RBrace => {
                        if brace_depth == 0 {
                            break;
                        }
                        brace_depth -= 1;
                        i += 1;
                        if brace_depth == 0 {
                            break;
                        }
                    }
                    KdlToken::Sep if brace_depth == 0 => {
                        i += 1;
                        break;
                    }
                    _ => {
                        i += 1;
                    }
                }
            }
        } else if i < tokens.len() {
            // Inline `/-`: skip either a `{ ... }` children block or a single argument/property
            if tokens[i] == KdlToken::LBrace {
                let mut brace_depth = 1usize;
                i += 1;
                while i < tokens.len() && brace_depth > 0 {
                    match tokens[i] {
                        KdlToken::LBrace => brace_depth += 1,
                        KdlToken::RBrace => brace_depth -= 1,
                        _ => {}
                    }
                    i += 1;
                }
            } else {
                i += 1;
            }
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::GlobalInputEvent;
    use crate::hotkey::HotkeyMatcher;

    /// Linux `<linux/input-event-codes.h>` constants used in unit tests.
    const EVDEV_KEY_1: u16 = 2;
    const EVDEV_KEY_P: u16 = 25;
    const EVDEV_KEY_A: u16 = 30;
    const EVDEV_KEY_K: u16 = 37;
    const EVDEV_KEY_LEFTSHIFT: u16 = 42;
    const EVDEV_KEY_LEFTALT: u16 = 56;
    const EVDEV_KEY_SPACE: u16 = 57;
    const EVDEV_KEY_CAPSLOCK: u16 = 58;

    #[test]
    fn xkb_ctrl_nocaps_translates_capslock_58_to_control_l_while_default_translates_to_caps_lock() {
        // 1. With `options = "ctrl:nocaps"`, evdev KEY_CAPSLOCK (58) -> Control_L / "ctrl"
        let mut nocaps =
            XkbTranslator::with_options("ctrl:nocaps").expect("compile ctrl:nocaps keymap");
        assert_eq!(
            nocaps.keysym_for_evdev(EVDEV_KEY_CAPSLOCK).raw(),
            keysyms::KEY_Control_L
        );

        let down = nocaps
            .key_down(EVDEV_KEY_CAPSLOCK)
            .expect("translate KEY_CAPSLOCK press");
        assert_eq!(down.keysym.raw(), keysyms::KEY_Control_L);
        assert_eq!(down.key_id, "ctrl");
        assert!(down.is_left_hand);
        assert!(
            nocaps.modifiers().ctrl,
            "ctrl modifier must be active while remapped CapsLock is held"
        );

        let up = nocaps
            .key_up(EVDEV_KEY_CAPSLOCK)
            .expect("translate KEY_CAPSLOCK release");
        assert_eq!(up.key_id, "ctrl");
        assert!(
            !nocaps.modifiers().ctrl,
            "ctrl modifier must clear when remapped CapsLock is released"
        );

        // 2. With default empty options `""`, evdev KEY_CAPSLOCK (58) -> Caps_Lock / "caps"
        let mut default_xkb = XkbTranslator::with_options("").expect("compile default keymap");
        assert_eq!(
            default_xkb.keysym_for_evdev(EVDEV_KEY_CAPSLOCK).raw(),
            keysyms::KEY_Caps_Lock
        );

        let caps_down = default_xkb
            .key_down(EVDEV_KEY_CAPSLOCK)
            .expect("translate default KEY_CAPSLOCK press");
        assert_eq!(caps_down.keysym.raw(), keysyms::KEY_Caps_Lock);
        assert_eq!(caps_down.key_id, "caps");
        assert!(
            !default_xkb.modifiers().ctrl,
            "default CapsLock must not activate ctrl modifier"
        );
        let _ = default_xkb.key_up(EVDEV_KEY_CAPSLOCK);
    }

    #[test]
    fn pure_keysym_classification_maps_ids_and_alternating_hands() {
        let a = classify_keysym(xkb::Keysym::new(u32::from(b'A'))).unwrap();
        assert_eq!(a.key_id, "a");
        assert!(a.is_left_hand);

        let p = classify_keysym(xkb::Keysym::new(u32::from(b'p'))).unwrap();
        assert_eq!(p.key_id, "p");
        assert!(!p.is_left_hand);

        let space = classify_keysym(xkb::Keysym::new(keysyms::KEY_space)).unwrap();
        assert_eq!(space.key_id, "space");

        let enter = classify_keysym(xkb::Keysym::new(keysyms::KEY_Return)).unwrap();
        assert_eq!(enter.key_id, "enter");
        assert!(!enter.is_left_hand);

        let lshift = classify_keysym(xkb::Keysym::new(keysyms::KEY_Shift_L)).unwrap();
        assert_eq!(lshift.key_id, "shift");
        assert!(lshift.is_left_hand);

        let rshift = classify_keysym(xkb::Keysym::new(keysyms::KEY_Shift_R)).unwrap();
        assert_eq!(rshift.key_id, "shift");
        assert!(!rshift.is_left_hand);

        assert!(classify_keysym(xkb::Keysym::new(keysyms::KEY_NoSymbol)).is_none());
    }

    #[test]
    fn xkb_and_hotkey_matcher_work_end_to_end_with_ctrl_nocaps_and_shifted_digits() {
        let mut xkb = XkbTranslator::with_options("ctrl:nocaps").unwrap();
        let mut matcher = HotkeyMatcher::new(Some("Ctrl+Alt+K"), true);

        // Hold physical CapsLock (remapped to Ctrl) + LeftAlt + K -> PauseHotkeyTriggered!
        let _ = xkb.key_down(EVDEV_KEY_CAPSLOCK).unwrap();
        let _ = xkb.key_down(EVDEV_KEY_LEFTALT).unwrap();
        let k_down = xkb.key_down(EVDEV_KEY_K).unwrap();
        assert_eq!(k_down.key_id, "k");
        assert_eq!(
            matcher.match_key_down(xkb.modifiers(), &k_down.key_id),
            Some(GlobalInputEvent::PauseHotkeyTriggered)
        );
        let _ = xkb.key_up(EVDEV_KEY_K);
        let _ = xkb.key_up(EVDEV_KEY_CAPSLOCK);

        // Now hold LeftAlt + LeftShift + KEY_1 -> even though Shift shifts `1` to `!`,
        // XkbTranslator resolves key_id = "1" and triggers ExpressionHotkeyTriggered(1)!
        let _ = xkb.key_down(EVDEV_KEY_LEFTSHIFT).unwrap();
        let one_down = xkb.key_down(EVDEV_KEY_1).unwrap();
        assert_eq!(one_down.key_id, "1");
        assert_eq!(
            matcher.match_key_down(xkb.modifiers(), &one_down.key_id),
            Some(GlobalInputEvent::ExpressionHotkeyTriggered(1))
        );

        // Release Shift BEFORE releasing KEY_1: KeyUp still emits exact key_id "1"!
        let _ = xkb.key_up(EVDEV_KEY_LEFTSHIFT);
        let one_up = xkb.key_up(EVDEV_KEY_1).unwrap();
        assert_eq!(one_up.key_id, "1");
        let _ = xkb.key_up(EVDEV_KEY_LEFTALT);

        // Default Alt+Shift+P pause hotkey check
        matcher.set_pause_hotkey("Alt+Shift+P").unwrap();
        let _ = xkb.key_down(EVDEV_KEY_LEFTALT);
        let _ = xkb.key_down(EVDEV_KEY_LEFTSHIFT);
        let p_down = xkb.key_down(EVDEV_KEY_P).unwrap();
        assert_eq!(p_down.key_id, "p");
        assert_eq!(
            matcher.match_key_down(xkb.modifiers(), &p_down.key_id),
            Some(GlobalInputEvent::PauseHotkeyTriggered)
        );
        let _ = xkb.key_up(EVDEV_KEY_P);
        let _ = xkb.key_up(EVDEV_KEY_LEFTSHIFT);
        let _ = xkb.key_up(EVDEV_KEY_LEFTALT);

        // Regular typing check
        let a_down = xkb.key_down(EVDEV_KEY_A).unwrap();
        assert_eq!(a_down.key_id, "a");
        assert!(a_down.is_left_hand);
        let space_down = xkb.key_down(EVDEV_KEY_SPACE).unwrap();
        assert_eq!(space_down.key_id, "space");
    }

    #[test]
    fn parses_niri_config_kdl_xkb_block_and_ignores_comments_and_slashdash() {
        let sample_kdl = r#"
            environment {
                EDITOR "nvim"
                // Fake comment with xkb { options "caps:swapescape" }
            }

            /- input {
                keyboard {
                    xkb {
                        options "caps:none"
                    }
                }
            }

            input {
                keyboard {
                    /* Nested block comment /* xkb { options "wrong" } */ still comment */
                    xkb {
                        layout "us"
                        /- options "compose:ralt"
                        options "ctrl:nocaps"
                    }
                    repeat-delay 250
                    repeat-rate 50
                }
            }
        "#;

        let cfg = parse_niri_xkb_config(sample_kdl);
        assert_eq!(cfg.layout.as_deref(), Some("us"));
        assert_eq!(cfg.options.as_deref(), Some("ctrl:nocaps"));
        assert_eq!(cfg.variant, None);
    }

    #[test]
    fn unclassified_nosymbol_keycode_remains_balanced_across_key_down_and_key_up() {
        let mut xkb = XkbTranslator::with_options("").expect("compile default keymap");
        // Unassigned evdev KEY_RESERVED (0 -> XKB keycode 8) produces KEY_NoSymbol (classify_keysym == None)
        let unmapped_evdev: u16 = 0;
        let raw_xkb_code = XkbTranslator::evdev_to_xkb_keycode(unmapped_evdev).raw();
        assert_eq!(
            xkb.keysym_for_evdev(unmapped_evdev).raw(),
            keysyms::KEY_NoSymbol
        );

        assert!(xkb.key_down(unmapped_evdev).is_none());
        assert_eq!(xkb.depressed.get(&raw_xkb_code), Some(&None));
        // Duplicate press while depressed is ignored
        assert!(xkb.key_down(unmapped_evdev).is_none());

        // Release balances xkb::State::update_key(Up) and clears depressed map
        assert!(xkb.key_up(unmapped_evdev).is_none());
        assert!(!xkb.depressed.contains_key(&raw_xkb_code));
    }
}
