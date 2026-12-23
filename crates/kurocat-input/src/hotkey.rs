//! Global hotkey chord parsing and live XKB modifier matching.
//!
//! Supports human-readable hotkey specifications such as `"Alt+Shift+P"`,
//! `"Ctrl+Alt+K"`, `"Super+Shift+H"`, and single function keys like `"F9"`
//! (case-insensitive and tolerant of surrounding spaces). Because `kurocat-input`
//! opens `evdev` nodes strictly read-only without grabbing, detected hotkeys
//! never swallow keys from applications.

use std::fmt;
use std::str::FromStr;

use thiserror::Error;

use crate::events::GlobalInputEvent;

/// Default KuroCat global pause/resume hotkey (`ProfileSettings::pause_hotkey`).
pub const DEFAULT_PAUSE_HOTKEY: &str = "Alt+Shift+P";

/// Snapshot of active keyboard modifiers derived from `xkb::State`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct ModifiersState {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub super_key: bool,
}

/// Validation errors returned by [`HotkeyChord::parse`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum HotkeyParseError {
    #[error("hotkey string is empty")]
    Empty,
    #[error("hotkey string contains an empty `+`-delimited token")]
    EmptyToken,
    #[error("hotkey chord must contain a non-modifier trigger key")]
    MissingTriggerKey,
    #[error("hotkey chord cannot contain multiple trigger keys (`{first}` and `{second}`)")]
    MultipleTriggerKeys { first: String, second: String },
    #[error("unrecognized hotkey key or modifier `{0}`")]
    UnknownToken(String),
}

/// Parsed global hotkey chord (`Modifiers + Key`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HotkeyChord {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub super_key: bool,
    pub key: String,
}

impl HotkeyChord {
    /// Parse a human-readable hotkey chord like `"Alt+Shift+P"`, `"Ctrl+Alt+K"`,
    /// or `"Super+Shift+H"` (case-insensitive and tolerant of spaces).
    pub fn parse(raw: &str) -> Result<Self, HotkeyParseError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(HotkeyParseError::Empty);
        }

        let parts: Vec<&str> = trimmed.split('+').map(str::trim).collect();
        let mut tokens: Vec<&str> = Vec::with_capacity(parts.len());
        let mut idx = 0;
        while idx < parts.len() {
            if !parts[idx].is_empty() {
                tokens.push(parts[idx]);
                idx += 1;
            } else if idx > 0 && idx + 1 < parts.len() && parts[idx + 1].is_empty() {
                // Handle `"Ctrl++"` / `"Ctrl + +"` where `+` itself is the trigger key.
                tokens.push("+");
                idx += 2;
            } else {
                return Err(HotkeyParseError::EmptyToken);
            }
        }

        let mut ctrl = false;
        let mut alt = false;
        let mut shift = false;
        let mut super_key = false;
        let mut trigger_key: Option<String> = None;

        for token in tokens {
            match parse_modifier_token(token) {
                Some(ParsedModifier::Ctrl) => ctrl = true,
                Some(ParsedModifier::Alt) => alt = true,
                Some(ParsedModifier::Shift) => shift = true,
                Some(ParsedModifier::Super) => super_key = true,
                None => {
                    let canonical = canonicalize_hotkey_key(token)
                        .ok_or_else(|| HotkeyParseError::UnknownToken(token.to_string()))?;
                    if let Some(existing) = trigger_key {
                        return Err(HotkeyParseError::MultipleTriggerKeys {
                            first: existing,
                            second: canonical,
                        });
                    }
                    trigger_key = Some(canonical);
                }
            }
        }

        let key = trigger_key.ok_or(HotkeyParseError::MissingTriggerKey)?;
        Ok(Self {
            ctrl,
            alt,
            shift,
            super_key,
            key,
        })
    }

    /// Returns `true` when `mods` and logical `key_id` exactly match this chord.
    pub fn matches(&self, mods: ModifiersState, key_id: &str) -> bool {
        if self.ctrl != mods.ctrl
            || self.alt != mods.alt
            || self.shift != mods.shift
            || self.super_key != mods.super_key
        {
            return false;
        }
        match canonicalize_hotkey_key(key_id) {
            Some(canonical) => self.key == canonical,
            None => self.key.eq_ignore_ascii_case(key_id.trim()),
        }
    }
}

impl FromStr for HotkeyChord {
    type Err = HotkeyParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl fmt::Display for HotkeyChord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut first = true;
        let mut push = |part: &str, f: &mut fmt::Formatter<'_>| -> fmt::Result {
            if !first {
                f.write_str("+")?;
            }
            first = false;
            f.write_str(part)
        };

        if self.ctrl {
            push("Ctrl", f)?;
        }
        if self.alt {
            push("Alt", f)?;
        }
        if self.shift {
            push("Shift", f)?;
        }
        if self.super_key {
            push("Super", f)?;
        }
        if !first {
            f.write_str("+")?;
        }
        f.write_str(&self.key.to_ascii_uppercase())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParsedModifier {
    Ctrl,
    Alt,
    Shift,
    Super,
}

fn parse_modifier_token(raw: &str) -> Option<ParsedModifier> {
    let lower = raw.trim().to_ascii_lowercase();
    match lower.as_str() {
        "ctrl" | "control" | "ctl" | "lctrl" | "rctrl" | "⌃" => Some(ParsedModifier::Ctrl),
        "alt" | "option" | "opt" | "lalt" | "ralt" | "altgr" | "mod1" | "⌥" => {
            Some(ParsedModifier::Alt)
        }
        "shift" | "shft" | "lshift" | "rshift" | "⇧" => Some(ParsedModifier::Shift),
        "super" | "meta" | "win" | "windows" | "logo" | "cmd" | "command" | "mod4" | "lwin"
        | "rwin" | "⌘" => Some(ParsedModifier::Super),
        _ => None,
    }
}

/// Normalize a trigger key name or alias into a canonical KuroCat `key_id`
/// matching [`crate::xkb::classify_keysym`].
pub fn canonicalize_hotkey_key(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let lower = trimmed.to_ascii_lowercase();
    if parse_modifier_token(&lower).is_some() {
        return None;
    }

    if lower.len() == 1 {
        let b = lower.as_bytes()[0];
        if b.is_ascii_lowercase() || b.is_ascii_digit() {
            return Some(lower);
        }
    }

    // Function keys F1..F24
    if let Some(num_str) = lower.strip_prefix('f') {
        if let Ok(n) = num_str.parse::<u8>() {
            if (1..=24).contains(&n) {
                return Some(format!("f{n}"));
            }
        }
    }

    // Numpad digit aliases: num0..num9, kp0..kp9, kp_0..kp_9, numpad0..numpad9
    for prefix in ["numpad", "num", "kp_", "kp"] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            if rest.len() == 1 && rest.as_bytes()[0].is_ascii_digit() {
                return Some(rest.to_string());
            }
        }
    }

    // KeyA..KeyZ / Digit0..Digit9 web code aliases
    if let Some(letter) = lower.strip_prefix("key") {
        if letter.len() == 1 && letter.as_bytes()[0].is_ascii_lowercase() {
            return Some(letter.to_string());
        }
    }
    if let Some(digit) = lower.strip_prefix("digit") {
        if digit.len() == 1 && digit.as_bytes()[0].is_ascii_digit() {
            return Some(digit.to_string());
        }
    }

    let mapped = match lower.as_str() {
        "space" | "spacebar" => "space",
        "enter" | "return" | "kp_enter" => "enter",
        "esc" | "escape" => "esc",
        "tab" => "tab",
        "backspace" | "bs" | "bksp" => "backspace",
        "delete" | "del" => "delete",
        "insert" | "ins" => "insert",
        "caps" | "capslock" | "caps_lock" => "caps",
        "up" | "arrowup" => "up",
        "down" | "arrowdown" => "down",
        "left" | "arrowleft" => "left",
        "right" | "arrowright" => "right",
        "home" => "home",
        "end" => "end",
        "pageup" | "pgup" | "prior" | "page_up" => "pageup",
        "pagedown" | "pgdn" | "next" | "page_down" => "pagedown",
        "-" | "_" | "minus" | "hyphen" | "underscore" | "kp_subtract" => "minus",
        "=" | "+" | "equal" | "equals" | "plus" | "kp_add" => "equal",
        "[" | "{" | "lb" | "bracketleft" | "lbracket" => "bracketleft",
        "]" | "}" | "rb" | "bracketright" | "rbracket" => "bracketright",
        "\\" | "|" | "bslash" | "backslash" => "backslash",
        ";" | ":" | "semi" | "semicolon" => "semicolon",
        "'" | "\"" | "quote" | "apostrophe" => "quote",
        "," | "<" | "comma" => "comma",
        "." | ">" | "dot" | "period" | "kp_decimal" => "period",
        "/" | "?" | "slash" | "kp_divide" => "slash",
        "`" | "~" | "grave" | "backquote" | "tilde" => "grave",
        "*" | "kp_multiply" | "multiply" => "kp_multiply",
        "numlock" | "num_lock" => "numlock",
        "scrolllock" | "scroll_lock" => "scrolllock",
        "print" | "printscreen" | "prtsc" | "sysrq" => "print",
        "pause" | "break" => "pause",
        "menu" | "apps" => "menu",
        _ => return None,
    };

    Some(mapped.to_string())
}

/// Modifier prefix used for built-in expression hotkeys (`0..=6`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExpressionHotkeyModifiers {
    /// Upstream KuroCat default: `Alt+Shift+0..=6` (`0` = neutral, `1..=6` = expressions).
    #[default]
    AltShift,
    /// Alternative `Ctrl+Alt+0..=6` prefix.
    CtrlAlt,
}

impl ExpressionHotkeyModifiers {
    fn required_modifiers(self) -> ModifiersState {
        match self {
            Self::AltShift => ModifiersState {
                ctrl: false,
                alt: true,
                shift: true,
                super_key: false,
            },
            Self::CtrlAlt => ModifiersState {
                ctrl: true,
                alt: true,
                shift: false,
                super_key: false,
            },
        }
    }
}

/// Stateful/configurable global hotkey detector evaluated on logical key-down events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeyMatcher {
    pause_chord: Option<HotkeyChord>,
    expression_hotkeys_enabled: bool,
    expression_modifiers: ExpressionHotkeyModifiers,
}

impl Default for HotkeyMatcher {
    fn default() -> Self {
        Self::new(Some(DEFAULT_PAUSE_HOTKEY), true)
    }
}

impl HotkeyMatcher {
    /// Construct a matcher from an optional pause hotkey string (`None` or `""` disables)
    /// and the `expression_hotkeys_enabled` flag.
    pub fn new(pause_hotkey_spec: Option<&str>, expression_hotkeys_enabled: bool) -> Self {
        let mut matcher = Self {
            pause_chord: None,
            expression_hotkeys_enabled,
            expression_modifiers: ExpressionHotkeyModifiers::default(),
        };
        if let Some(spec) = pause_hotkey_spec {
            let _ = matcher.set_pause_hotkey(spec);
        }
        matcher
    }

    /// Update the pause hotkey specification (`""` disables it cleanly).
    pub fn set_pause_hotkey(
        &mut self,
        spec: &str,
    ) -> Result<Option<&HotkeyChord>, HotkeyParseError> {
        let trimmed = spec.trim();
        if trimmed.is_empty() {
            self.pause_chord = None;
            return Ok(None);
        }
        let parsed = HotkeyChord::parse(trimmed)?;
        self.pause_chord = Some(parsed);
        Ok(self.pause_chord.as_ref())
    }

    /// Return the currently configured pause hotkey chord, if active.
    pub fn pause_chord(&self) -> Option<&HotkeyChord> {
        self.pause_chord.as_ref()
    }

    /// Enable or disable global expression hotkeys (`0..=6`).
    pub fn set_expression_hotkeys_enabled(&mut self, enabled: bool) {
        self.expression_hotkeys_enabled = enabled;
    }

    /// Whether expression hotkeys are currently enabled.
    pub fn expression_hotkeys_enabled(&self) -> bool {
        self.expression_hotkeys_enabled
    }

    /// Override the modifier combination required for expression hotkeys (`0..=6`).
    pub fn set_expression_modifiers(&mut self, modifiers: ExpressionHotkeyModifiers) {
        self.expression_modifiers = modifiers;
    }

    /// Check whether a non-repeat key-down with active `mods` and logical `key_id`
    /// triggers the global pause hotkey or an expression hotkey.
    pub fn match_key_down(&self, mods: ModifiersState, key_id: &str) -> Option<GlobalInputEvent> {
        if let Some(pause) = &self.pause_chord {
            if pause.matches(mods, key_id) {
                return Some(GlobalInputEvent::PauseHotkeyTriggered);
            }
        }

        if self.expression_hotkeys_enabled && mods == self.expression_modifiers.required_modifiers()
        {
            if let Some(slot) = parse_expression_slot(key_id) {
                return Some(GlobalInputEvent::ExpressionHotkeyTriggered(slot));
            }
        }

        None
    }
}

fn parse_expression_slot(key_id: &str) -> Option<u8> {
    let canonical = canonicalize_hotkey_key(key_id)?;
    if canonical.len() == 1 {
        let byte = canonical.as_bytes()[0];
        if (b'0'..=b'6').contains(&byte) {
            return Some(byte - b'0');
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_chords_case_insensitively_with_whitespace_and_aliases() {
        let pause = HotkeyChord::parse("Alt+Shift+P").expect("parse Alt+Shift+P");
        assert_eq!(
            pause,
            HotkeyChord {
                ctrl: false,
                alt: true,
                shift: true,
                super_key: false,
                key: "p".to_string(),
            }
        );
        assert_eq!(pause.to_string(), "Alt+Shift+P");

        let spaced = HotkeyChord::parse("  alt + SHIFT +  p ").expect("parse spaced");
        assert_eq!(spaced, pause);

        let ctrl_alt_k = HotkeyChord::parse("Ctrl+Alt+K").expect("parse Ctrl+Alt+K");
        assert_eq!(
            ctrl_alt_k,
            HotkeyChord {
                ctrl: true,
                alt: true,
                shift: false,
                super_key: false,
                key: "k".to_string(),
            }
        );

        let super_shift_h = HotkeyChord::parse("super + shift + h").expect("parse Super+Shift+H");
        assert_eq!(
            super_shift_h,
            HotkeyChord {
                ctrl: false,
                alt: false,
                shift: true,
                super_key: true,
                key: "h".to_string(),
            }
        );

        let single_fn = HotkeyChord::parse("f9").expect("parse F9");
        assert_eq!(
            single_fn,
            HotkeyChord {
                ctrl: false,
                alt: false,
                shift: false,
                super_key: false,
                key: "f9".to_string(),
            }
        );

        let ctrl_plus = HotkeyChord::parse("Ctrl + +").expect("parse Ctrl++");
        assert!(ctrl_plus.ctrl);
        assert_eq!(ctrl_plus.key, "equal");
    }

    #[test]
    fn rejects_malformed_hotkey_strings() {
        assert_eq!(HotkeyChord::parse("   "), Err(HotkeyParseError::Empty));
        assert_eq!(
            HotkeyChord::parse("Alt+Shift"),
            Err(HotkeyParseError::MissingTriggerKey)
        );
        assert_eq!(
            HotkeyChord::parse("Alt+Shift+"),
            Err(HotkeyParseError::EmptyToken)
        );
        assert_eq!(HotkeyChord::parse("+P"), Err(HotkeyParseError::EmptyToken));
        assert!(matches!(
            HotkeyChord::parse("Ctrl+A+B"),
            Err(HotkeyParseError::MultipleTriggerKeys { .. })
        ));
        assert!(matches!(
            HotkeyChord::parse("Ctrl+NotARealKey"),
            Err(HotkeyParseError::UnknownToken(_))
        ));
    }

    #[test]
    fn matches_exact_modifiers_and_rejects_non_matching_chords() {
        let chord = HotkeyChord::parse("Alt+Shift+P").unwrap();
        let exact_mods = ModifiersState {
            ctrl: false,
            alt: true,
            shift: true,
            super_key: false,
        };
        assert!(chord.matches(exact_mods, "p"));
        assert!(chord.matches(exact_mods, "P"));

        // Extra Ctrl held -> must NOT match
        assert!(!chord.matches(
            ModifiersState {
                ctrl: true,
                ..exact_mods
            },
            "p"
        ));
        // Missing Shift -> must NOT match
        assert!(!chord.matches(
            ModifiersState {
                shift: false,
                ..exact_mods
            },
            "p"
        ));
        // Extra Super held -> must NOT match
        assert!(!chord.matches(
            ModifiersState {
                super_key: true,
                ..exact_mods
            },
            "p"
        ));
        // Different key -> must NOT match
        assert!(!chord.matches(exact_mods, "k"));
        // Modifier key alone -> must NOT match
        assert!(!chord.matches(exact_mods, "shift"));
    }

    #[test]
    fn hotkey_matcher_detects_pause_and_expression_hotkeys() {
        let mut matcher = HotkeyMatcher::default();
        let alt_shift = ModifiersState {
            ctrl: false,
            alt: true,
            shift: true,
            super_key: false,
        };

        assert_eq!(
            matcher.match_key_down(alt_shift, "p"),
            Some(GlobalInputEvent::PauseHotkeyTriggered)
        );
        assert_eq!(
            matcher.match_key_down(alt_shift, "1"),
            Some(GlobalInputEvent::ExpressionHotkeyTriggered(1))
        );
        assert_eq!(
            matcher.match_key_down(alt_shift, "6"),
            Some(GlobalInputEvent::ExpressionHotkeyTriggered(6))
        );
        assert_eq!(
            matcher.match_key_down(alt_shift, "0"),
            Some(GlobalInputEvent::ExpressionHotkeyTriggered(0))
        );
        assert_eq!(matcher.match_key_down(alt_shift, "7"), None);

        // Disabling expression hotkeys suppresses 0..=6 while preserving pauseHotkey
        matcher.set_expression_hotkeys_enabled(false);
        assert_eq!(matcher.match_key_down(alt_shift, "1"), None);
        assert_eq!(
            matcher.match_key_down(alt_shift, "p"),
            Some(GlobalInputEvent::PauseHotkeyTriggered)
        );

        // Disabling pauseHotkey with empty string
        matcher.set_pause_hotkey("").unwrap();
        assert_eq!(matcher.match_key_down(alt_shift, "p"), None);
    }
}
