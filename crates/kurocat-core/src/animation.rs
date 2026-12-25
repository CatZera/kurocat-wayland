//! Pure, deterministic animation timeline primitives and constants.
//!
//! Zero wall-clock globals (`Instant` / `SystemTime`) are used here so all
//! state transitions driven by `tick(dt_secs)` are 100% reproducible in unit tests.

use std::f32::consts::TAU;

use serde::{Deserialize, Serialize};

/// Duration of a single left/right paw typing strike impulse.
pub const PAW_STRIKE_DURATION_SECS: f32 = 0.16;

/// Full natural blink cycle period in seconds.
pub const BLINK_PERIOD_SECS: f32 = 3.8;

/// Active eyelid-closure window within each blink cycle in seconds.
pub const BLINK_WINDOW_SECS: f32 = 0.18;

/// Natural idle tail sway frequency in cycles per second.
pub const TAIL_SWAY_HZ: f32 = 0.65;

/// Duration of nose-boop or tail-tap click reaction animations.
pub const CLICK_REACTION_DURATION_SECS: f32 = 0.75;

/// Default lifetime of a speech/chat bubble before auto-expiry.
pub const DEFAULT_BUBBLE_DURATION_SECS: f32 = 4.5;

/// Fade-out tail window at the end of a bubble's lifetime.
pub const BUBBLE_FADE_OUT_SECS: f32 = 0.35;

/// Auto-fade duration (~1.1s) for `Guest Typing Feedback` badge on `v_key` pulses.
pub const GUEST_TYPING_BADGE_DURATION_SECS: f32 = 1.1;

/// Subtle alternating paw-tap pulse duration in `CompanionProp::Pure` mode.
pub const PURE_PAW_TAP_DURATION_SECS: f32 = 0.22;

/// Exponential cursor-follow responsiveness rate (1/s).
pub const CURSOR_FOLLOW_RATE: f32 = 14.0;

/// Left or right forepaw identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PawSide {
    #[default]
    Left,
    Right,
}

impl PawSide {
    /// Return the opposite paw for alternating typing / `pure` paw-tap strikes.
    pub fn opposite(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
        }
    }
}

/// Interactive click/petting reaction region on the cat (5 distinct cat hit zones).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClickTarget {
    Nose,
    Chin,
    Tail,
    Head,
    Body,
}

/// Facial expression state triggered by hotkeys, reactions, or panel controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PetExpression {
    #[default]
    Neutral,
    Happy,
    Squint,
    Surprised,
    Sleepy,
    Love,
    Angry,
    Wink,
}

impl PetExpression {
    pub const ALL: [Self; 8] = [
        Self::Neutral,
        Self::Happy,
        Self::Squint,
        Self::Surprised,
        Self::Sleepy,
        Self::Love,
        Self::Angry,
        Self::Wink,
    ];

    pub const fn name_zh(self) -> &'static str {
        match self {
            Self::Neutral => "默认",
            Self::Happy => "开心",
            Self::Squint => "眯眼",
            Self::Surprised => "惊讶",
            Self::Sleepy => "犯困",
            Self::Love => "喜欢",
            Self::Angry => "生气",
            Self::Wink => "眨眼",
        }
    }

    pub const fn name_en(self) -> &'static str {
        match self {
            Self::Neutral => "Neutral",
            Self::Happy => "Happy",
            Self::Squint => "Squint",
            Self::Surprised => "Surprised",
            Self::Sleepy => "Sleepy",
            Self::Love => "Love",
            Self::Angry => "Angry",
            Self::Wink => "Wink",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Neutral => Self::Happy,
            Self::Happy => Self::Squint,
            Self::Squint => Self::Surprised,
            Self::Surprised => Self::Sleepy,
            Self::Sleepy => Self::Love,
            Self::Love => Self::Angry,
            Self::Angry => Self::Wink,
            Self::Wink => Self::Neutral,
        }
    }
}

/// Active speech or Visit chat bubble with deterministic countdown expiry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpeechBubble {
    pub text: String,
    pub remaining_secs: f32,
    pub total_secs: f32,
}

impl SpeechBubble {
    /// Construct a new non-empty speech bubble with positive duration.
    pub fn new(text: impl Into<String>, duration_secs: f32) -> Option<Self> {
        let trimmed = text.into().trim().to_string();
        if trimmed.is_empty() {
            return None;
        }
        let dur = if duration_secs.is_finite() && duration_secs > 0.0 {
            duration_secs
        } else {
            DEFAULT_BUBBLE_DURATION_SECS
        };
        Some(Self {
            text: trimmed,
            remaining_secs: dur,
            total_secs: dur,
        })
    }

    /// Advance countdown by `dt_secs`; returns `true` while still alive.
    pub fn tick(&mut self, dt_secs: f32) -> bool {
        let dt = sanitize_dt(dt_secs);
        self.remaining_secs = (self.remaining_secs - dt).max(0.0);
        self.remaining_secs > 0.0
    }

    /// Alpha multiplier (`0.0..=1.0`) fading smoothly during the final `BUBBLE_FADE_OUT_SECS`.
    pub fn alpha_factor(&self) -> f32 {
        if self.remaining_secs <= 0.0 {
            0.0
        } else if self.remaining_secs < BUBBLE_FADE_OUT_SECS {
            (self.remaining_secs / BUBBLE_FADE_OUT_SECS).clamp(0.0, 1.0)
        } else {
            1.0
        }
    }
}

/// Sanitize `dt_secs` so negative, `NaN`, or infinite step inputs never corrupt timelines.
#[inline]
pub fn sanitize_dt(dt_secs: f32) -> f32 {
    if dt_secs.is_finite() && dt_secs > 0.0 {
        dt_secs
    } else {
        0.0
    }
}

/// Subtract `dt` from a countdown timer, clamping at `0.0`.
#[inline]
pub fn decay_timer(timer: &mut f32, dt_secs: f32) {
    let dt = sanitize_dt(dt_secs);
    if !timer.is_finite() || *timer <= dt {
        *timer = 0.0;
    } else {
        *timer -= dt;
    }
}

/// Advance a normalized periodic phase in `[0.0, 1.0)` without long-running drift.
#[inline]
pub fn advance_phase(phase: f32, frequency_hz: f32, dt_secs: f32) -> f32 {
    let base = if phase.is_finite() {
        phase.rem_euclid(1.0)
    } else {
        0.0
    };
    let dt = sanitize_dt(dt_secs);
    if !frequency_hz.is_finite() || frequency_hz <= 0.0 || dt == 0.0 {
        return base;
    }
    (base + dt * frequency_hz).rem_euclid(1.0)
}

/// Compute eyelid closure (`0.0` wide open .. `1.0` fully closed) from normalized `blink_phase` (`0.0..1.0`).
///
/// The closure happens symmetrically at the end of each blink cycle `[1.0 - window_ratio, 1.0)`
/// so a freshly initialized pet (`blink_phase == 0.0`) starts with eyes open.
pub fn blink_closure_from_phase(blink_phase: f32) -> f32 {
    let phase = if blink_phase.is_finite() {
        blink_phase.rem_euclid(1.0)
    } else {
        0.0
    };
    let window_ratio = (BLINK_WINDOW_SECS / BLINK_PERIOD_SECS).clamp(0.01, 0.5);
    let start = 1.0 - window_ratio;
    if phase < start {
        return 0.0;
    }
    // Triangle/sine pulse peaking at midpoint of [start, 1.0)
    let local = (phase - start) / window_ratio; // 0.0..1.0
    (local * std::f32::consts::PI).sin().clamp(0.0, 1.0)
}

/// Compute normalized sinusoidal tail sway offset (`-1.0..=1.0`) from `tail_sway_phase` (`0.0..1.0`).
#[inline]
pub fn tail_sway_from_phase(tail_sway_phase: f32) -> f32 {
    let phase = if tail_sway_phase.is_finite() {
        tail_sway_phase.rem_euclid(1.0)
    } else {
        0.0
    };
    (phase * TAU).sin()
}

/// Frame-rate-independent exponential smoothing in 2D (`0.0..=1.0` coordinates).
pub fn smooth_follow_2d(current: [f32; 2], target: [f32; 2], rate: f32, dt_secs: f32) -> [f32; 2] {
    let dt = sanitize_dt(dt_secs);
    if dt == 0.0 || rate <= 0.0 {
        return current;
    }
    let alpha = 1.0 - (-rate * dt).exp();
    [
        (current[0] + (target[0] - current[0]) * alpha).clamp(0.0, 1.0),
        (current[1] + (target[1] - current[1]) * alpha).clamp(0.0, 1.0),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blink_starts_open_and_closes_near_cycle_end() {
        assert_eq!(blink_closure_from_phase(0.0), 0.0);
        assert_eq!(blink_closure_from_phase(0.5), 0.0);

        let window_ratio = BLINK_WINDOW_SECS / BLINK_PERIOD_SECS;
        let peak_phase = 1.0 - window_ratio * 0.5;
        let closure = blink_closure_from_phase(peak_phase);
        assert!(closure > 0.99, "expected full blink at peak, got {closure}");
    }

    #[test]
    fn sanitize_and_phase_wrap_resist_bad_inputs() {
        assert_eq!(sanitize_dt(-1.0), 0.0);
        assert_eq!(sanitize_dt(f32::NAN), 0.0);
        assert_eq!(sanitize_dt(f32::INFINITY), 0.0);

        let p = advance_phase(0.9, 1.0, 0.25);
        assert!((p - 0.15).abs() < 1e-5);
    }

    #[test]
    fn speech_bubble_fades_and_expires_deterministically() {
        assert!(SpeechBubble::new("   ", 2.0).is_none());

        let mut b = SpeechBubble::new(" 喵呜~ ", 1.0).expect("valid bubble");
        assert_eq!(b.text, "喵呜~");
        assert_eq!(b.alpha_factor(), 1.0);

        assert!(b.tick(0.8)); // 0.2s remaining (< 0.35s fade window)
        assert!(b.alpha_factor() > 0.0 && b.alpha_factor() < 1.0);

        assert!(!b.tick(0.25)); // expired
        assert_eq!(b.remaining_secs, 0.0);
        assert_eq!(b.alpha_factor(), 0.0);
    }
}
