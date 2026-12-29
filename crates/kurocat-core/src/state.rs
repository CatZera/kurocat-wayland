//! Pure deterministic domain state machines for the host pet (`PetState`) and
//! visiting friend (`GuestPetState`).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::animation::{
    advance_phase, blink_closure_from_phase, decay_timer, sanitize_dt, smooth_follow_2d,
    tail_sway_from_phase, ClickTarget, FloatingKeyBubble, PawSide, PetExpression, SpeechBubble,
    BLINK_PERIOD_SECS, BLINK_WINDOW_SECS, CLICK_REACTION_DURATION_SECS, CURSOR_FOLLOW_RATE,
    DEFAULT_BUBBLE_DURATION_SECS, GUEST_TYPING_BADGE_DURATION_SECS, MAX_ACTIVE_KEY_BUBBLES,
    PAW_STRIKE_DURATION_SECS, PURE_PAW_TAP_DURATION_SECS, TAIL_SWAY_HZ,
};
use crate::breeds::{breed_palette, BreedPalette, CollarColor, DEFAULT_BREED_ID};
use crate::keyboard::{
    is_right_edge_tail_key, resolve_65_key_spec, screen_oriented_key_uv, screen_paw_for_key,
    Key65Spec,
};
use crate::profile::{
    canonical_tail_key_id, normalize_opacity, normalize_scale, KeyboardOrientation,
    NameTagMaterial, ProfileSettings, TailKeyMode, DEFAULT_TAIL_KEY_IDS,
};
use crate::rig::{CatPose, CatRig, FpsPacingTier};
use crate::wardrobe::AccessoryLoadout;

fn default_show_key_bubbles() -> bool {
    true
}

fn default_tail_key_ids() -> Vec<String> {
    DEFAULT_TAIL_KEY_IDS
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}

/// Domain state machine for the user's primary desktop pet `Overlay Surface`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PetState {
    pub breed: String,
    pub paused: bool,
    pub scale: f32,
    pub opacity: f32,
    /// Emit rising/fading floating keycap pop-up bubbles on keystrokes (`ProfileSettings::show_key_bubbles`).
    #[serde(default = "default_show_key_bubbles")]
    pub show_key_bubbles: bool,
    /// Active desk keyboard & peripheral orientation (`"cat"` facing the cat by default).
    #[serde(default)]
    pub keyboard_orientation: KeyboardOrientation,
    /// Active 3rd-hand tail-key participation mode (`"smart"` by default).
    #[serde(default)]
    pub tail_key_mode: TailKeyMode,
    /// Configured custom tail-key identifiers (`ProfileSettings.extra["tailKeyIds"]`).
    #[serde(default = "default_tail_key_ids")]
    pub tail_key_ids: Vec<String>,
    /// Target normalized mouse cursor position (`[0.0..=1.0, 0.0..=1.0]`).
    pub cursor_target: [f32; 2],
    /// Smoothed normalized mouse cursor position used for paw/eye tracking.
    pub cursor_position: [f32; 2],
    /// Active logical key identifiers currently held down.
    pub pressed_keys: BTreeSet<String>,
    /// Most recent key identifier struck by the left paw (keeps reach target steady during linger/tuck).
    #[serde(default)]
    pub last_left_key_id: Option<String>,
    /// Most recent key identifier struck by the right paw (keeps reach target steady during linger/tuck).
    #[serde(default)]
    pub last_right_key_id: Option<String>,
    /// Most recent key identifier struck by the 3rd-hand tail (keeps reach target steady during linger/retract).
    #[serde(default)]
    pub last_tail_key_id: Option<String>,
    #[serde(default)]
    held_key_paws: BTreeMap<String, PawSide>,
    #[serde(default)]
    held_tail_keys: BTreeSet<String>,
    /// Active rising/fading floating keycap pop-up bubbles (`showKeyBubbles`).
    #[serde(default)]
    pub key_bubbles: Vec<FloatingKeyBubble>,
    /// Remaining duration (seconds) of left-paw key-strike animation.
    pub left_paw_timer_secs: f32,
    /// Remaining duration (seconds) of right-paw key-strike animation.
    pub right_paw_timer_secs: f32,
    /// Last paw used when alternating untargeted key strikes.
    pub last_strike_paw: PawSide,
    /// Normalized blink timeline phase in `[0.0, 1.0)`.
    pub blink_phase: f32,
    /// Normalized tail sway timeline phase in `[0.0, 1.0)`.
    pub tail_sway_phase: f32,
    /// Remaining duration (seconds) of nose-boop click reaction.
    pub nose_click_timer_secs: f32,
    /// Remaining duration (seconds) of tail-tap click reaction.
    pub tail_click_timer_secs: f32,
    /// Most recent interactive click target while a reaction timer is active.
    pub last_click_target: Option<ClickTarget>,
    /// Active speech/chat bubble with deterministic countdown expiry.
    pub active_bubble: Option<SpeechBubble>,
    /// Current facial expression.
    pub expression: PetExpression,
    /// Optional countdown after which `expression` auto-reverts to `PetExpression::Neutral`.
    pub expression_timer_secs: Option<f32>,
    /// Deterministic second-order spring rig producing [`CatPose`] (ADR 0008).
    #[serde(default)]
    pub rig: CatRig,
}

impl Default for PetState {
    fn default() -> Self {
        Self::new(DEFAULT_BREED_ID)
    }
}

impl PetState {
    /// Create a fresh `PetState` with default scale (`1.0`), opacity (`1.0`), and centered cursor.
    pub fn new(breed: impl Into<String>) -> Self {
        let breed_str = breed.into();
        let clean_breed = if breed_str.trim().is_empty() {
            DEFAULT_BREED_ID.to_string()
        } else {
            breed_str.trim().to_string()
        };
        Self {
            breed: clean_breed,
            paused: false,
            scale: 1.0,
            opacity: 1.0,
            show_key_bubbles: true,
            keyboard_orientation: KeyboardOrientation::Cat,
            tail_key_mode: TailKeyMode::Smart,
            tail_key_ids: default_tail_key_ids(),
            cursor_target: [0.5, 0.5],
            cursor_position: [0.5, 0.5],
            pressed_keys: BTreeSet::new(),
            last_left_key_id: None,
            last_right_key_id: None,
            last_tail_key_id: None,
            held_key_paws: BTreeMap::new(),
            held_tail_keys: BTreeSet::new(),
            key_bubbles: Vec::new(),
            left_paw_timer_secs: 0.0,
            right_paw_timer_secs: 0.0,
            last_strike_paw: PawSide::Right,
            blink_phase: 0.0,
            tail_sway_phase: 0.0,
            nose_click_timer_secs: 0.0,
            tail_click_timer_secs: 0.0,
            last_click_target: None,
            active_bubble: None,
            expression: PetExpression::Neutral,
            expression_timer_secs: None,
            rig: CatRig::new(),
        }
    }

    /// Initialize `PetState` directly from a loaded `ProfileSettings`.
    pub fn from_profile(settings: &ProfileSettings) -> Self {
        let mut state = Self::new(&settings.cat_breed);
        state.apply_profile(settings);
        state
    }

    /// Synchronize breed, clamped scale, clamped opacity, `showKeyBubbles`, `keyboardOrientation`,
    /// `tailKeyMode`, and `tailKeyIds` from `ProfileSettings`.
    pub fn apply_profile(&mut self, settings: &ProfileSettings) {
        let trimmed = settings.cat_breed.trim();
        self.breed = if trimmed.is_empty() {
            DEFAULT_BREED_ID.to_string()
        } else {
            trimmed.to_string()
        };
        self.scale = normalize_scale(settings.scale) as f32;
        self.opacity = normalize_opacity(settings.opacity) as f32;
        self.set_show_key_bubbles(settings.show_key_bubbles);
        let next_orientation = settings.keyboard_orientation_mode();
        if self.keyboard_orientation != next_orientation {
            let prev_orientation = self.keyboard_orientation;
            self.keyboard_orientation = next_orientation;
            self.last_left_key_id = None;
            self.last_right_key_id = None;
            for (k, paw) in &mut self.held_key_paws {
                let human_paw = match prev_orientation {
                    KeyboardOrientation::Cat => paw.opposite(),
                    KeyboardOrientation::Viewer => *paw,
                };
                *paw = screen_paw_for_key(
                    resolve_65_key_spec(k),
                    self.keyboard_orientation,
                    Some(human_paw),
                );
            }
            self.sync_held_key_paws();
        }
        self.tail_key_mode = settings.tail_key_mode();
        self.tail_key_ids = settings.tail_key_ids();
        if self.tail_key_mode == TailKeyMode::Off {
            self.held_tail_keys.clear();
            self.rig.clear_tail_key();
        }
    }

    /// Enable or disable floating keycap pop-up bubbles; disabling clears any active keycap bubbles.
    pub fn set_show_key_bubbles(&mut self, enabled: bool) {
        self.show_key_bubbles = enabled;
        if !enabled {
            self.key_bubbles.clear();
        }
    }

    /// Resolve the `[u8; 4]` RGBA `BreedPalette` for `self.breed` (falling back to `black`).
    pub fn palette(&self) -> BreedPalette {
        breed_palette(&self.breed)
    }

    /// Pause or resume live global key/mouse animation capture.
    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
        self.rig.set_paused(paused);
        if paused {
            self.pressed_keys.clear();
            self.held_key_paws.clear();
            self.held_tail_keys.clear();
            self.key_bubbles.clear();
            self.left_paw_timer_secs = 0.0;
            self.right_paw_timer_secs = 0.0;
            self.rig.left_paw_timer_secs = 0.0;
            self.rig.right_paw_timer_secs = 0.0;
            self.rig.mouse_click_timer_secs = 0.0;
            self.rig.clear_tail_key();
        }
    }

    fn sync_held_key_paws(&mut self) {
        let has_left = self.held_key_paws.values().any(|&p| p == PawSide::Left);
        let has_right = self.held_key_paws.values().any(|&p| p == PawSide::Right);
        self.rig.set_key_held(PawSide::Left, has_left);
        self.rig.set_key_held(PawSide::Right, has_right);
        self.rig.set_tail_key_held(!self.held_tail_keys.is_empty());
    }

    /// Return the currently held key assigned to `paw`, or the last key struck by `paw` during linger.
    pub fn active_key_for_paw(&self, paw: PawSide) -> Option<&str> {
        self.held_key_paws
            .iter()
            .rfind(|&(_, &p)| p == paw)
            .map(|(k, _)| k.as_str())
            .or(match paw {
                PawSide::Left => self.last_left_key_id.as_deref(),
                PawSide::Right => self.last_right_key_id.as_deref(),
            })
    }

    /// Return the currently held key assigned to the 3rd-hand tail, or the last tail key during linger.
    pub fn active_tail_key(&self) -> Option<&str> {
        self.held_tail_keys
            .iter()
            .next_back()
            .map(String::as_str)
            .or(self.last_tail_key_id.as_deref())
    }

    fn should_use_tail_for_key(&self, raw_key: &str, spec: &Key65Spec) -> bool {
        match self.tail_key_mode {
            TailKeyMode::Off => false,
            TailKeyMode::Custom => {
                let cid = canonical_tail_key_id(raw_key);
                self.tail_key_ids
                    .iter()
                    .any(|entry| canonical_tail_key_id(entry) == cid)
            }
            TailKeyMode::Edge => is_right_edge_tail_key(spec, self.keyboard_orientation),
            TailKeyMode::Smart => {
                let left_held = self
                    .held_key_paws
                    .values()
                    .filter(|&&p| p == PawSide::Left)
                    .count();
                let right_held = self
                    .held_key_paws
                    .values()
                    .filter(|&&p| p == PawSide::Right)
                    .count();
                let actively_mousing =
                    self.rig.is_mouse_button_held() || self.rig.mouse_paw_hold_secs > 0.0;
                let right_busy = right_held > 0 || self.right_paw_timer_secs > 0.0;
                let third_hand_busy = (actively_mousing && right_busy)
                    || (left_held > 0 && right_held > 0)
                    || (left_held + right_held >= 2);
                third_hand_busy
                    || matches!(spec.id, "enter" | "space")
                    || is_right_edge_tail_key(spec, self.keyboard_orientation)
            }
        }
    }

    /// Toggle `paused` state and return the new `paused` boolean.
    pub fn toggle_paused(&mut self) -> bool {
        let next = !self.paused;
        self.set_paused(next);
        next
    }

    /// Record a physical mouse/trackpad motion update (`0.0..=1.0` on each axis), waking from sleep
    /// and refreshing mouse-follow body lean even when clamped at screen borders.
    pub fn on_mouse_move(&mut self, x: f32, y: f32) {
        if self.paused {
            return;
        }
        let cx = if x.is_finite() {
            x.clamp(0.0, 1.0)
        } else {
            0.5
        };
        let cy = if y.is_finite() {
            y.clamp(0.0, 1.0)
        } else {
            0.5
        };
        self.cursor_target = [cx, cy];
        self.rig.on_mouse_move(cx, cy);
    }

    /// Update normalized mouse cursor tracking target (`0.0..=1.0` on each axis).
    pub fn set_cursor_target(&mut self, x: f32, y: f32) {
        if self.paused {
            return;
        }
        let cx = if x.is_finite() {
            x.clamp(0.0, 1.0)
        } else {
            0.5
        };
        let cy = if y.is_finite() {
            y.clamp(0.0, 1.0)
        } else {
            0.5
        };
        self.cursor_target = [cx, cy];
        self.rig.set_cursor_target(cx, cy);
    }

    /// Record a key-down event and trigger either a 3rd-hand tail strike (`tailKeyMode`) or a
    /// left/right forepaw strike (ignored while `paused` or on repeat).
    pub fn on_key_down(&mut self, key_id: impl Into<String>, preferred_paw: Option<PawSide>) {
        if self.paused {
            return;
        }
        let key = key_id.into().trim().to_string();
        if key.is_empty() || !self.pressed_keys.insert(key.clone()) {
            return;
        }

        if self.show_key_bubbles {
            if let Some(bubble) = FloatingKeyBubble::from_key_id(&key) {
                if self.key_bubbles.len() >= MAX_ACTIVE_KEY_BUBBLES {
                    self.key_bubbles.remove(0);
                }
                self.key_bubbles.push(bubble);
            }
        }

        let spec = resolve_65_key_spec(&key);
        if self.should_use_tail_for_key(&key, spec) {
            let (tu, tv) = screen_oriented_key_uv(spec, self.keyboard_orientation, true);
            self.last_tail_key_id = Some(key.clone());
            self.held_tail_keys.insert(key);
            self.sync_held_key_paws();
            self.rig.on_tail_key_down(tu, tv);
            return;
        }

        let paw = screen_paw_for_key(spec, self.keyboard_orientation, preferred_paw);
        self.last_strike_paw = paw;
        self.held_key_paws.insert(key.clone(), paw);
        match paw {
            PawSide::Left => {
                self.left_paw_timer_secs = PAW_STRIKE_DURATION_SECS;
                self.last_left_key_id = Some(key);
            }
            PawSide::Right => {
                self.right_paw_timer_secs = PAW_STRIKE_DURATION_SECS;
                self.last_right_key_id = Some(key);
            }
        }
        self.sync_held_key_paws();
        self.rig.on_key_down(paw);
    }

    /// Record a global mouse/trackpad button click (ignored while `paused`).
    pub fn on_mouse_click(&mut self) {
        if self.paused {
            return;
        }
        self.rig.on_mouse_click();
    }

    /// Update whether at least one global mouse/trackpad button is held down.
    pub fn set_mouse_button_held(&mut self, held: bool) {
        self.rig.set_mouse_button_held(!self.paused && held);
    }

    /// Record a key-up event, removing `key_id` from `pressed_keys`.
    pub fn on_key_up(&mut self, key_id: &str) {
        let trimmed = key_id.trim();
        self.pressed_keys.remove(trimmed);
        self.held_key_paws.remove(trimmed);
        self.held_tail_keys.remove(trimmed);
        self.sync_held_key_paws();
    }

    /// Trigger an immediate blink closure.
    pub fn trigger_blink(&mut self) {
        let window_ratio = (BLINK_WINDOW_SECS / BLINK_PERIOD_SECS).clamp(0.01, 0.5);
        self.blink_phase = 1.0 - window_ratio;
        self.rig.trigger_blink();
    }

    /// Trigger a click/petting reaction on one of the 5 cat hit zones.
    pub fn trigger_click_reaction(&mut self, target: ClickTarget) {
        self.last_click_target = Some(target);
        match target {
            ClickTarget::Nose => self.nose_click_timer_secs = CLICK_REACTION_DURATION_SECS,
            ClickTarget::Tail => self.tail_click_timer_secs = CLICK_REACTION_DURATION_SECS,
            ClickTarget::Chin | ClickTarget::Head | ClickTarget::Body => {}
        }
        self.rig.trigger_hit_zone(target);
    }

    /// Convenience helper for nose-boop sneeze reaction.
    pub fn trigger_nose_click(&mut self) {
        self.trigger_click_reaction(ClickTarget::Nose);
    }

    /// Convenience helper for chin-scratch hearts reaction.
    pub fn trigger_chin_click(&mut self) {
        self.trigger_click_reaction(ClickTarget::Chin);
    }

    /// Convenience helper for tail-poke yowl reaction.
    pub fn trigger_tail_click(&mut self) {
        self.trigger_click_reaction(ClickTarget::Tail);
    }

    /// Convenience helper for head-pet happy squint reaction.
    pub fn trigger_head_click(&mut self) {
        self.trigger_click_reaction(ClickTarget::Head);
    }

    /// Convenience helper for body-tap bounce reaction.
    pub fn trigger_body_click(&mut self) {
        self.trigger_click_reaction(ClickTarget::Body);
    }

    /// Begin scruff-drag dangle when the `Overlay Surface` drag begins.
    pub fn on_drag_start(&mut self) {
        self.rig.on_drag_start();
    }

    /// Feed live `Overlay Surface` drag velocity `(vx_px_per_sec, vy_px_per_sec)`.
    pub fn on_drag_move(&mut self, vx_px_per_sec: f32, vy_px_per_sec: f32) {
        self.rig.on_drag_move(vx_px_per_sec, vy_px_per_sec);
    }

    /// Finish scruff-drag dangle and trigger a soft landing bounce.
    pub fn on_drag_end(&mut self) {
        self.rig.on_drag_end();
    }

    /// Snapshot the live renderer-agnostic [`CatPose`] produced by `self.rig`.
    pub fn pose(&self) -> CatPose {
        let mut pose = self.rig.pose(self.expression);
        pose.pacing = self.pacing_tier();
        pose
    }

    /// Recommended multi-tier FPS pacing hint (`Active` 30 Hz -> `Idle` 15 Hz -> `Sleep` 4 Hz / static).
    pub fn pacing_tier(&self) -> FpsPacingTier {
        if !self.key_bubbles.is_empty() {
            return FpsPacingTier::Active;
        }
        let base = self.rig.pacing_tier();
        if self.active_bubble.is_some() || self.expression_timer_secs.is_some() {
            match base {
                FpsPacingTier::Active => FpsPacingTier::Active,
                _ => FpsPacingTier::Idle,
            }
        } else {
            base
        }
    }

    /// Combined remaining click reaction timer in seconds (`max(nose, tail)`).
    pub fn click_reaction_timer_secs(&self) -> f32 {
        self.nose_click_timer_secs.max(self.tail_click_timer_secs)
    }

    /// Show or replace the active speech/chat bubble (`duration_secs <= 0` uses default lifetime).
    pub fn show_bubble(&mut self, text: impl Into<String>, duration_secs: f32) {
        self.active_bubble = SpeechBubble::new(text, duration_secs);
    }

    /// Show a speech/chat bubble using `DEFAULT_BUBBLE_DURATION_SECS`.
    pub fn show_default_bubble(&mut self, text: impl Into<String>) {
        self.show_bubble(text, DEFAULT_BUBBLE_DURATION_SECS);
    }

    /// Clear any active speech/chat bubble immediately.
    pub fn clear_bubble(&mut self) {
        self.active_bubble = None;
    }

    /// Set a persistent facial expression (`expression_timer_secs = None`).
    pub fn set_expression(&mut self, expression: PetExpression) {
        self.expression = expression;
        self.expression_timer_secs = None;
    }

    /// Set a temporary facial expression that reverts to `Neutral` after `duration_secs`.
    pub fn set_timed_expression(&mut self, expression: PetExpression, duration_secs: f32) {
        let dur = sanitize_dt(duration_secs);
        self.expression = expression;
        self.expression_timer_secs = if dur > 0.0 && expression != PetExpression::Neutral {
            Some(dur)
        } else {
            None
        };
    }

    /// Normalized eyelid closure (`0.0` wide open .. `1.0` closed).
    pub fn eye_closed_amount(&self) -> f32 {
        blink_closure_from_phase(self.blink_phase)
            .max(self.rig.pose(self.expression).eyelid_closure)
    }

    /// Normalized sinusoidal tail sway offset (`-1.0..=1.0`).
    pub fn tail_sway_offset(&self) -> f32 {
        tail_sway_from_phase(self.tail_sway_phase)
    }

    /// Advance all animation timelines deterministically by `dt_secs` with zero wall-clock reads.
    pub fn tick(&mut self, dt_secs: f32) {
        let dt = sanitize_dt(dt_secs);
        if dt == 0.0 {
            return;
        }

        decay_timer(&mut self.left_paw_timer_secs, dt);
        decay_timer(&mut self.right_paw_timer_secs, dt);
        decay_timer(&mut self.nose_click_timer_secs, dt);
        decay_timer(&mut self.tail_click_timer_secs, dt);

        if let Some(mut rem) = self.expression_timer_secs {
            decay_timer(&mut rem, dt);
            if rem == 0.0 {
                self.expression = PetExpression::Neutral;
                self.expression_timer_secs = None;
            } else {
                self.expression_timer_secs = Some(rem);
            }
        }

        if let Some(bubble) = &mut self.active_bubble {
            if !bubble.tick(dt) {
                self.active_bubble = None;
            }
        }

        self.key_bubbles.retain_mut(|b| b.tick(dt));

        if !self.paused {
            self.cursor_position = smooth_follow_2d(
                self.cursor_position,
                self.cursor_target,
                CURSOR_FOLLOW_RATE,
                dt,
            );
        }

        self.blink_phase = advance_phase(self.blink_phase, 1.0 / BLINK_PERIOD_SECS, dt);
        let tail_hz = if self.paused {
            TAIL_SWAY_HZ * 0.5
        } else {
            TAIL_SWAY_HZ
        };
        self.tail_sway_phase = advance_phase(self.tail_sway_phase, tail_hz, dt);
        self.rig.tick(dt, self.paused, self.expression);

        if self.nose_click_timer_secs == 0.0
            && self.tail_click_timer_secs == 0.0
            && self.rig.boop_timer_secs == 0.0
            && self.rig.chin_timer_secs == 0.0
            && self.rig.tail_yowl_timer_secs == 0.0
            && self.rig.head_pet_timer_secs == 0.0
            && self.rig.ear_twitch_left == 0.0
            && self.rig.ear_twitch_right == 0.0
        {
            self.last_click_target = None;
        }
    }
}

/// Docking layout mode for a visiting friend's `Overlay Surface` relative to the host pet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum GuestDockMode {
    #[default]
    #[serde(rename = "beside")]
    Beside,
    #[serde(rename = "free")]
    Free,
    #[serde(rename = "stack")]
    Stack,
    #[serde(
        rename = "stack-host-top",
        alias = "stack_host_top",
        alias = "stackHostTop"
    )]
    StackHostTop,
    #[serde(rename = "co-type", alias = "co_type", alias = "coType")]
    CoType,
    #[serde(rename = "edge-left", alias = "edge_left", alias = "edgeLeft")]
    EdgeLeft,
    #[serde(rename = "edge-right", alias = "edge_right", alias = "edgeRight")]
    EdgeRight,
}

impl GuestDockMode {
    pub const ALL: [Self; 7] = [
        Self::Beside,
        Self::Free,
        Self::Stack,
        Self::StackHostTop,
        Self::CoType,
        Self::EdgeLeft,
        Self::EdgeRight,
    ];

    /// Parse an official KuroCat `VisitGuestDockMode` wire/config string.
    pub fn from_wire_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "free" => Self::Free,
            "stack" => Self::Stack,
            "stack-host-top" | "stack_host_top" | "stackhosttop" => Self::StackHostTop,
            "co-type" | "co_type" | "cotype" => Self::CoType,
            "edge-left" | "edge_left" | "edgeleft" => Self::EdgeLeft,
            "edge-right" | "edge_right" | "edgeright" => Self::EdgeRight,
            _ => Self::Beside,
        }
    }

    /// Official wire string identifier.
    pub fn as_wire_str(self) -> &'static str {
        match self {
            Self::Beside => "beside",
            Self::Free => "free",
            Self::Stack => "stack",
            Self::StackHostTop => "stack-host-top",
            Self::CoType => "co-type",
            Self::EdgeLeft => "edge-left",
            Self::EdgeRight => "edge-right",
        }
    }

    /// Localized Chinese display name.
    pub const fn name_zh(self) -> &'static str {
        match self {
            Self::Beside => "并排",
            Self::Free => "自由",
            Self::Stack => "叠猫猫",
            Self::StackHostTop => "主猫在上",
            Self::CoType => "共敲键盘",
            Self::EdgeLeft => "靠左边缘",
            Self::EdgeRight => "靠右边缘",
        }
    }

    /// English display name.
    pub const fn name_en(self) -> &'static str {
        match self {
            Self::Beside => "Beside",
            Self::Free => "Free",
            Self::Stack => "Stack",
            Self::StackHostTop => "Host Top",
            Self::CoType => "Co-Type",
            Self::EdgeLeft => "Edge Left",
            Self::EdgeRight => "Edge Right",
        }
    }
}

/// Companion stage prop displayed with a visiting friend's cat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum CompanionProp {
    Pure,
    #[default]
    Cushion,
    Keyboard,
    Book,
    Cafe,
    Scratcher,
}

impl CompanionProp {
    pub const ALL: [Self; 6] = [
        Self::Pure,
        Self::Cushion,
        Self::Keyboard,
        Self::Book,
        Self::Cafe,
        Self::Scratcher,
    ];

    /// Parse an official KuroCat `VisitGuestProp` wire string.
    pub fn from_wire_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pure" => Self::Pure,
            "keyboard" => Self::Keyboard,
            "book" => Self::Book,
            "cafe" => Self::Cafe,
            "scratcher" => Self::Scratcher,
            _ => Self::Cushion,
        }
    }

    /// Official wire string identifier.
    pub fn as_wire_str(self) -> &'static str {
        match self {
            Self::Pure => "pure",
            Self::Cushion => "cushion",
            Self::Keyboard => "keyboard",
            Self::Book => "book",
            Self::Cafe => "cafe",
            Self::Scratcher => "scratcher",
        }
    }

    /// Localized Chinese display name.
    pub const fn name_zh(self) -> &'static str {
        match self {
            Self::Pure => "纯猫无道具",
            Self::Cushion => "软垫",
            Self::Keyboard => "小键盘",
            Self::Book => "阅读书本",
            Self::Cafe => "咖啡下午茶",
            Self::Scratcher => "猫抓板",
        }
    }

    /// English display name.
    pub const fn name_en(self) -> &'static str {
        match self {
            Self::Pure => "Pure",
            Self::Cushion => "Cushion",
            Self::Keyboard => "Keyboard",
            Self::Book => "Book",
            Self::Cafe => "Cafe",
            Self::Scratcher => "Scratcher",
        }
    }
}

/// Domain state machine for a visiting friend's cat `Overlay Surface`, including
/// local-only `Guest Typing Feedback` driven by official `v_key` events.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GuestPetState {
    pub friend_uid: String,
    pub nick: String,
    pub breed: String,
    pub dock_mode: GuestDockMode,
    pub prop: CompanionProp,
    /// Auto-fading countdown (~1.1s) for the `Guest Typing Feedback` badge.
    pub typing_badge_timer_secs: f32,
    /// Subtle paw-tap countdown active only when `prop == CompanionProp::Pure`.
    pub pure_paw_tap_timer_secs: f32,
    /// Alternating paw side toggled on consecutive `pure` paw-tap pulses.
    pub pure_paw_side: PawSide,
    /// Active chat bubble sent by the visiting friend.
    pub chat_bubble: Option<SpeechBubble>,
    /// Local user setting (`visitGuestShowTyping`) controlling `Guest Typing Feedback`.
    pub show_guest_typing: bool,
    /// Normalized blink timeline phase in `[0.0, 1.0)`.
    pub blink_phase: f32,
    /// Normalized tail sway timeline phase in `[0.0, 1.0)`.
    pub tail_sway_phase: f32,
    /// Optional collar color shared via Visit `v_skin` or configured locally.
    #[serde(default)]
    pub collar_color: CollarColor,
    /// Optional visible collar-hung fish name tag synced via Visit `room_joined` / `v_skin`.
    #[serde(default)]
    pub name_tag: Option<String>,
    /// Metallic / enamel material for the guest's collar-hung fish name tag.
    #[serde(default)]
    pub name_tag_material: NameTagMaterial,
    /// Built-in **Wardrobe Loadout** synced via Visit `room_joined` / `v_skin`.
    #[serde(default)]
    pub wardrobe: AccessoryLoadout,
    /// Most recent interactive click target while a guest reaction is active.
    #[serde(default)]
    pub last_click_target: Option<ClickTarget>,
    /// Deterministic spring rig for guest reactions, breathing, and drag dangle.
    #[serde(default)]
    pub rig: CatRig,
}

impl GuestPetState {
    /// Construct a new `GuestPetState` for an incoming or outgoing Visit peer.
    pub fn new(
        friend_uid: impl Into<String>,
        nick: impl Into<String>,
        breed: impl Into<String>,
        show_guest_typing: bool,
    ) -> Self {
        let breed_str = breed.into();
        let clean_breed = if breed_str.trim().is_empty() {
            DEFAULT_BREED_ID.to_string()
        } else {
            breed_str.trim().to_string()
        };
        Self {
            friend_uid: friend_uid.into().trim().to_string(),
            nick: nick.into().trim().to_string(),
            breed: clean_breed,
            dock_mode: GuestDockMode::Beside,
            prop: CompanionProp::Cushion,
            typing_badge_timer_secs: 0.0,
            pure_paw_tap_timer_secs: 0.0,
            pure_paw_side: PawSide::Right,
            chat_bubble: None,
            show_guest_typing,
            blink_phase: 0.0,
            tail_sway_phase: 0.0,
            collar_color: CollarColor::None,
            name_tag: None,
            name_tag_material: NameTagMaterial::Silver,
            wardrobe: AccessoryLoadout::default(),
            last_click_target: None,
            rig: CatRig::new(),
        }
    }

    /// Resolve the `[u8; 4]` RGBA `BreedPalette` for `self.breed` (falling back to `black`).
    pub fn palette(&self) -> BreedPalette {
        breed_palette(&self.breed)
    }

    /// Update the local `show_guest_typing` flag; disabling immediately hides active typing feedback.
    pub fn set_show_guest_typing(&mut self, enabled: bool) {
        self.show_guest_typing = enabled;
        if !enabled {
            self.typing_badge_timer_secs = 0.0;
            self.pure_paw_tap_timer_secs = 0.0;
        }
    }

    /// Switch companion prop; clears any active `pure` paw-tap pulse when leaving `CompanionProp::Pure`.
    pub fn set_prop(&mut self, prop: CompanionProp) {
        self.prop = prop;
        if prop != CompanionProp::Pure {
            self.pure_paw_tap_timer_secs = 0.0;
        }
    }

    /// Handle an incoming official `v_key` event from the visiting peer.
    ///
    /// Refreshes the ~1.1s `Guest Typing Feedback` badge timer when `show_guest_typing` is enabled,
    /// and triggers an alternating left/right paw-tap pulse in prop-free `CompanionProp::Pure` mode.
    pub fn on_remote_key_pulse(&mut self) {
        if !self.show_guest_typing {
            return;
        }
        self.typing_badge_timer_secs = GUEST_TYPING_BADGE_DURATION_SECS;
        if self.prop == CompanionProp::Pure {
            self.pure_paw_side = self.pure_paw_side.opposite();
            self.pure_paw_tap_timer_secs = PURE_PAW_TAP_DURATION_SECS;
        }
    }

    /// Returns `true` when the `Guest Typing Feedback` badge should be drawn.
    pub fn is_typing_badge_visible(&self) -> bool {
        self.show_guest_typing && self.typing_badge_timer_secs > 0.0
    }

    /// Returns `Some((paw_side, impulse_0_to_1))` when a `pure` paw-tap pulse is active.
    pub fn active_pure_paw_tap(&self) -> Option<(PawSide, f32)> {
        if self.show_guest_typing
            && self.prop == CompanionProp::Pure
            && self.pure_paw_tap_timer_secs > 0.0
        {
            let impulse =
                (self.pure_paw_tap_timer_secs / PURE_PAW_TAP_DURATION_SECS).clamp(0.0, 1.0);
            Some((self.pure_paw_side, impulse))
        } else {
            None
        }
    }

    /// Show or replace the visiting friend's chat bubble.
    pub fn show_chat_bubble(&mut self, text: impl Into<String>, duration_secs: f32) {
        self.chat_bubble = SpeechBubble::new(text, duration_secs);
    }

    /// Show a chat bubble with `DEFAULT_BUBBLE_DURATION_SECS`.
    pub fn show_default_chat_bubble(&mut self, text: impl Into<String>) {
        self.show_chat_bubble(text, DEFAULT_BUBBLE_DURATION_SECS);
    }

    /// Trigger a local visual click/petting reaction on one of the 5 guest cat hit zones.
    pub fn trigger_click_reaction(&mut self, target: ClickTarget) {
        self.last_click_target = Some(target);
        self.rig.trigger_hit_zone(target);
    }

    /// Convenience helper for guest nose-boop sneeze reaction.
    pub fn trigger_nose_click(&mut self) {
        self.trigger_click_reaction(ClickTarget::Nose);
    }

    /// Convenience helper for guest chin-scratch hearts reaction.
    pub fn trigger_chin_click(&mut self) {
        self.trigger_click_reaction(ClickTarget::Chin);
    }

    /// Convenience helper for guest tail-poke yowl reaction.
    pub fn trigger_tail_click(&mut self) {
        self.trigger_click_reaction(ClickTarget::Tail);
    }

    /// Convenience helper for guest head-pet happy squint reaction.
    pub fn trigger_head_click(&mut self) {
        self.trigger_click_reaction(ClickTarget::Head);
    }

    /// Convenience helper for guest body-tap bounce reaction.
    pub fn trigger_body_click(&mut self) {
        self.trigger_click_reaction(ClickTarget::Body);
    }

    /// Recommended multi-tier FPS pacing tier for the visiting guest cat.
    pub fn pacing_tier(&self) -> FpsPacingTier {
        if self.is_typing_badge_visible() || self.active_pure_paw_tap().is_some() {
            return FpsPacingTier::Active;
        }
        let base = self.rig.pacing_tier();
        if self.chat_bubble.is_some() {
            match base {
                FpsPacingTier::Active => FpsPacingTier::Active,
                _ => FpsPacingTier::Idle,
            }
        } else {
            base
        }
    }

    /// Advance guest animation timelines deterministically by `dt_secs` with zero wall-clock reads.
    pub fn tick(&mut self, dt_secs: f32) {
        let dt = sanitize_dt(dt_secs);
        if dt == 0.0 {
            return;
        }

        decay_timer(&mut self.typing_badge_timer_secs, dt);
        decay_timer(&mut self.pure_paw_tap_timer_secs, dt);

        if let Some(bubble) = &mut self.chat_bubble {
            if !bubble.tick(dt) {
                self.chat_bubble = None;
            }
        }

        let expr = if self.chat_bubble.is_some() {
            PetExpression::Happy
        } else {
            PetExpression::Neutral
        };
        self.rig.tick(dt, false, expr);
        if self.rig.pacing_tier() != FpsPacingTier::DeepSleepStatic {
            self.blink_phase = advance_phase(self.blink_phase, 1.0 / BLINK_PERIOD_SECS, dt);
            self.tail_sway_phase = advance_phase(self.tail_sway_phase, TAIL_SWAY_HZ, dt);
        }

        if self.rig.boop_timer_secs == 0.0
            && self.rig.chin_timer_secs == 0.0
            && self.rig.tail_yowl_timer_secs == 0.0
            && self.rig.head_pet_timer_secs == 0.0
            && self.rig.ear_twitch_left == 0.0
            && self.rig.ear_twitch_right == 0.0
        {
            self.last_click_target = None;
        }
    }

    /// Snapshot the live renderer-agnostic [`CatPose`] for the visiting friend's cat.
    pub fn pose(&self) -> CatPose {
        let expr = if self.chat_bubble.is_some() {
            PetExpression::Happy
        } else {
            PetExpression::Neutral
        };
        let pacing = self.pacing_tier();
        let mut pose = self.rig.pose(expr);
        if self.rig.pacing_tier() != FpsPacingTier::DeepSleepStatic {
            pose.eyelid_closure = pose
                .eyelid_closure
                .max(blink_closure_from_phase(self.blink_phase));
            pose.tail_sway = tail_sway_from_phase(self.tail_sway_phase);
        }
        pose.pacing = pacing;
        pose
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pet_state_alternates_paws_ignores_repeats_and_decays_deterministically() {
        let mut pet = PetState::new("ragdoll");
        assert_eq!(pet.palette().id, "ragdoll");

        pet.on_key_down("KeyA", None);
        assert!(pet.pressed_keys.contains("KeyA"));
        assert_eq!(pet.last_strike_paw, PawSide::Right);
        assert_eq!(pet.right_paw_timer_secs, PAW_STRIKE_DURATION_SECS);
        assert_eq!(pet.left_paw_timer_secs, 0.0);

        // Key repeat while held must not re-trigger strike
        pet.tick(0.06);
        let right_after_tick = pet.right_paw_timer_secs;
        pet.on_key_down("KeyA", None);
        assert_eq!(pet.right_paw_timer_secs, right_after_tick);

        // Viewer-left key in Cat orientation maps to viewer-left paw without crossing arms
        pet.on_key_down("KeyL", None);
        assert_eq!(pet.last_strike_paw, PawSide::Left);
        assert_eq!(pet.left_paw_timer_secs, PAW_STRIKE_DURATION_SECS);

        pet.on_key_up("KeyA");
        assert!(!pet.pressed_keys.contains("KeyA"));
        assert!(pet.pressed_keys.contains("KeyL"));

        // Advance past PAW_STRIKE_DURATION_SECS
        pet.tick(0.25);
        assert_eq!(pet.left_paw_timer_secs, 0.0);
        assert_eq!(pet.right_paw_timer_secs, 0.0);
    }

    #[test]
    fn pet_state_pause_blocks_input_and_clears_held_keys() {
        let mut pet = PetState::default();
        pet.on_key_down("Space", Some(PawSide::Left));
        assert!(!pet.pressed_keys.is_empty());

        assert!(pet.toggle_paused());
        assert!(pet.pressed_keys.is_empty());
        assert_eq!(pet.left_paw_timer_secs, 0.0);

        // Key & cursor updates ignored while paused
        pet.on_key_down("Enter", None);
        pet.set_cursor_target(1.0, 0.0);
        assert!(pet.pressed_keys.is_empty());
        assert_eq!(pet.cursor_target, [0.5, 0.5]);

        // Unpause restores live input
        assert!(!pet.toggle_paused());
        pet.set_cursor_target(1.2, -0.4);
        assert_eq!(pet.cursor_target, [1.0, 0.0]);
        pet.tick(0.5);
        assert!(pet.cursor_position[0] > 0.95);
        assert!(pet.cursor_position[1] < 0.05);
    }

    #[test]
    fn pet_state_click_reactions_bubbles_expressions_and_phases_advance() {
        let mut pet = PetState::new("calico");
        pet.trigger_nose_click();
        assert_eq!(pet.last_click_target, Some(ClickTarget::Nose));
        assert_eq!(pet.nose_click_timer_secs, CLICK_REACTION_DURATION_SECS);

        pet.show_bubble("你好呀！", 1.2);
        pet.set_timed_expression(PetExpression::Happy, 0.5);
        assert_eq!(pet.expression, PetExpression::Happy);

        pet.tick(0.6);
        assert_eq!(pet.expression, PetExpression::Neutral);
        assert!(pet.nose_click_timer_secs > 0.0);
        assert!(pet.active_bubble.is_some());
        assert!(pet.blink_phase > 0.0);
        assert!(pet.tail_sway_phase > 0.0);

        pet.tick(0.7);
        assert_eq!(pet.nose_click_timer_secs, 0.0);
        assert_eq!(pet.last_click_target, None);
        assert!(pet.active_bubble.is_none());
    }

    #[test]
    fn guest_pet_typing_feedback_and_pure_paw_tap_obey_toggle_and_prop() {
        let mut guest = GuestPetState::new("KC-7K9M3P2", "糯米团子", "orange", true);
        assert_eq!(guest.palette().id, "orange-tabby");
        assert_eq!(guest.dock_mode, GuestDockMode::Beside);
        assert_eq!(guest.prop, CompanionProp::Cushion);

        // In Cushion prop mode, v_key triggers ~1.1s badge timer without pure paw-tap
        guest.on_remote_key_pulse();
        assert!(guest.is_typing_badge_visible());
        assert!((guest.typing_badge_timer_secs - 1.1).abs() < 1e-6);
        assert!(guest.active_pure_paw_tap().is_none());

        guest.tick(0.6);
        assert!(guest.is_typing_badge_visible());
        guest.tick(0.55);
        assert!(!guest.is_typing_badge_visible());

        // Switch to Pure prop mode -> v_key triggers badge AND alternating left/right paw-tap
        guest.set_prop(CompanionProp::Pure);
        guest.on_remote_key_pulse();
        let (first_side, first_impulse) = guest.active_pure_paw_tap().expect("first pure tap");
        assert_eq!(first_side, PawSide::Left);
        assert!((first_impulse - 1.0).abs() < 1e-5);

        guest.on_remote_key_pulse();
        let (second_side, _) = guest.active_pure_paw_tap().expect("second pure tap");
        assert_eq!(second_side, PawSide::Right);

        // Disabling show_guest_typing immediately clears active badge & paw-tap and suppresses new pulses
        guest.set_show_guest_typing(false);
        assert!(!guest.is_typing_badge_visible());
        assert!(guest.active_pure_paw_tap().is_none());

        guest.on_remote_key_pulse();
        assert!(!guest.is_typing_badge_visible());
        assert_eq!(guest.typing_badge_timer_secs, 0.0);
    }

    #[test]
    fn pet_state_delegates_rig_pose_drag_hit_zones_and_pacing_cleanly() {
        let mut pet = PetState::new("black");
        assert_eq!(pet.pacing_tier(), FpsPacingTier::Active);

        pet.trigger_chin_click();
        pet.tick(0.1);
        assert!(pet.pose().chin_scratch_amount > 0.5);

        pet.on_drag_start();
        for dir in [1.0_f32, -1.0, 1.0, -1.0] {
            for _ in 0..3 {
                pet.on_drag_move(dir * 1300.0, 0.0);
                pet.tick(0.03);
            }
        }
        assert!(pet.pose().scruff_amount > 0.5);
        assert!(pet.pose().dizzy_amount > 0.5);
        pet.on_drag_end();

        // Advance 95s idle -> DeepSleepStatic unless bubble keeps it at Idle
        for _ in 0..950 {
            pet.tick(0.1);
        }
        assert_eq!(pet.pacing_tier(), FpsPacingTier::DeepSleepStatic);
        pet.show_bubble("梦话喵~", 1.0);
        assert_eq!(pet.pacing_tier(), FpsPacingTier::Idle);
    }

    #[test]
    fn dock_mode_and_companion_prop_wire_round_trip() {
        for mode in [
            GuestDockMode::Beside,
            GuestDockMode::Free,
            GuestDockMode::Stack,
            GuestDockMode::StackHostTop,
            GuestDockMode::CoType,
            GuestDockMode::EdgeLeft,
            GuestDockMode::EdgeRight,
        ] {
            assert_eq!(GuestDockMode::from_wire_str(mode.as_wire_str()), mode);
            let json = serde_json::to_string(&mode).unwrap();
            let parsed: GuestDockMode = serde_json::from_str(&json).unwrap();
            assert_eq!(parsed, mode);
        }

        for prop in CompanionProp::ALL {
            assert_eq!(CompanionProp::from_wire_str(prop.as_wire_str()), prop);
            let json = serde_json::to_string(&prop).unwrap();
            let parsed: CompanionProp = serde_json::from_str(&json).unwrap();
            assert_eq!(parsed, prop);
        }
    }

    #[test]
    fn floating_key_bubbles_spawn_rise_fade_cap_and_obey_toggle_and_pause() {
        let mut pet = PetState::new("ragdoll");
        assert!(pet.show_key_bubbles);
        assert!(pet.key_bubbles.is_empty());

        // Typing spawns readable labels and ignores held-key repeats
        pet.on_key_down("KeyA", None);
        assert_eq!(pet.key_bubbles.len(), 1);
        assert_eq!(pet.key_bubbles[0].label, "A");
        pet.on_key_down("KeyA", None);
        assert_eq!(pet.key_bubbles.len(), 1, "repeat must not duplicate bubble");

        // Rapid burst caps concurrent bubbles cleanly via FIFO eviction
        for k in ["s", "d", "f", "space", "enter", "backspace"] {
            pet.on_key_down(k, None);
        }
        assert_eq!(
            pet.key_bubbles.len(),
            crate::animation::MAX_ACTIVE_KEY_BUBBLES
        );
        assert_eq!(pet.key_bubbles.last().unwrap().label, "Bksp");

        // Rising and fading progress advances deterministically on tick
        pet.tick(0.35);
        assert!(pet.key_bubbles[0].rise_offset() > 0.4);
        pet.tick(0.35);
        assert!(pet.key_bubbles[0].alpha_factor() < 0.8);

        // Expires completely past KEY_BUBBLE_DURATION_SECS
        pet.tick(0.25);
        assert!(pet.key_bubbles.is_empty());

        // Disabling show_key_bubbles clears existing bubbles and suppresses new ones
        pet.on_key_down("q", None);
        assert_eq!(pet.key_bubbles.len(), 1);
        pet.set_show_key_bubbles(false);
        assert!(pet.key_bubbles.is_empty());
        pet.on_key_down("w", None);
        assert!(pet.key_bubbles.is_empty());

        // Re-enabling via ProfileSettings restores spawning; pausing clears & blocks
        let settings = ProfileSettings {
            show_key_bubbles: true,
            ..Default::default()
        };
        pet.apply_profile(&settings);
        pet.on_key_down("e", None);
        assert_eq!(pet.key_bubbles.len(), 1);
        pet.set_paused(true);
        assert!(pet.key_bubbles.is_empty());
        pet.on_key_down("r", None);
        assert!(pet.key_bubbles.is_empty());
    }

    #[test]
    fn guest_pet_local_hit_zone_reactions_drive_pose_and_keep_active_pacing_with_chat_bubble() {
        let mut guest = GuestPetState::new("KC-7K9M3P2", "糯米团子", "ragdoll", true);
        // Settle idle past IDLE_PACING_ONSET_SECS (2.4s) while showing a chat bubble
        guest.show_chat_bubble("在吗喵~", 10.0);
        for _ in 0..60 {
            guest.tick(0.05);
        }
        assert_eq!(guest.pacing_tier(), FpsPacingTier::Idle);

        // Nose boop triggers sneeze reaction and wakes pacing to Active even with chat bubble present
        guest.trigger_nose_click();
        assert_eq!(guest.last_click_target, Some(ClickTarget::Nose));
        guest.tick(0.05);
        assert!(guest.pose().boop_sneeze_amount > 0.6);
        assert_eq!(guest.pacing_tier(), FpsPacingTier::Active);

        // Chin scratch triggers floating-heart chin lift
        guest.trigger_chin_click();
        assert_eq!(guest.last_click_target, Some(ClickTarget::Chin));
        guest.tick(0.08);
        assert!(guest.pose().chin_scratch_amount > 0.6);

        // Tail poke triggers startled yowl recoil
        guest.trigger_tail_click();
        assert_eq!(guest.last_click_target, Some(ClickTarget::Tail));
        guest.tick(0.05);
        assert!(guest.pose().tail_yowl_amount > 0.6);

        // Head pet triggers happy head lean
        guest.trigger_head_click();
        assert_eq!(guest.last_click_target, Some(ClickTarget::Head));
        guest.tick(0.08);
        assert!(guest.pose().head_pet_amount > 0.6);

        // Body tap triggers plump mochi squash
        guest.trigger_body_click();
        guest.tick(0.04);
        assert!(guest.pose().squash > 0.08);

        // Reactions decay cleanly back to None
        for _ in 0..40 {
            guest.tick(0.05);
        }
        assert_eq!(guest.last_click_target, None);
    }

    #[test]
    fn pet_state_keeps_last_click_target_alive_while_any_rig_reaction_is_active() {
        let mut pet = PetState::new("black");

        pet.trigger_chin_click();
        pet.tick(0.10);
        assert_eq!(pet.last_click_target, Some(ClickTarget::Chin));
        for _ in 0..12 {
            pet.tick(0.10);
        }
        assert_eq!(pet.last_click_target, None);

        pet.trigger_head_click();
        pet.tick(0.10);
        assert_eq!(pet.last_click_target, Some(ClickTarget::Head));
        for _ in 0..11 {
            pet.tick(0.10);
        }
        assert_eq!(pet.last_click_target, None);

        pet.trigger_body_click();
        pet.tick(0.05);
        assert_eq!(pet.last_click_target, Some(ClickTarget::Body));
        for _ in 0..4 {
            pet.tick(0.10);
        }
        assert_eq!(pet.last_click_target, None);
    }

    #[test]
    fn guest_pet_state_pose_freezes_tail_sway_during_deep_sleep_static() {
        let mut guest = GuestPetState::new("KC-7K9M3P2", "糯米团子", "ragdoll", true);
        guest.tail_sway_phase = 0.25; // sin(TAU * 0.25) = 1.0 if unfrozen!
        for _ in 0..340 {
            guest.tick(0.25);
        }
        assert_eq!(guest.pacing_tier(), FpsPacingTier::DeepSleepStatic);
        let pose1 = guest.pose();
        assert_eq!(
            pose1.tail_sway, 0.0,
            "guest tail_sway must remain frozen at 0.0 during DeepSleepStatic"
        );
        guest.tick(0.13);
        let pose2 = guest.pose();
        assert_eq!(
            pose1, pose2,
            "guest CatPose must remain static across ticks in DeepSleepStatic"
        );
    }

    #[test]
    fn paws_stay_tucked_at_rest_reach_on_key_or_mouse_hold_and_tuck_back_after_inactivity() {
        let mut pet = PetState::new("ragdoll");
        let rest = pet.pose();
        assert_eq!(rest.left_paw_reach, 0.0);
        assert_eq!(rest.right_paw_reach, 0.0);
        assert_eq!(rest.mouse_paw_reach, 0.0);

        // 1. Holding a viewer-left key ("KeyJ" in default Cat orientation) keeps left_paw_reach
        // extended well past 0.55s until released
        pet.on_key_down("KeyJ", Some(PawSide::Right));
        for _ in 0..30 {
            pet.tick(1.0 / 30.0); // 1.0s held
        }
        let held_pose = pet.pose();
        assert!(
            held_pose.left_paw_reach > 0.92,
            "held viewer-left key must keep left_paw_reach extended, got {}",
            held_pose.left_paw_reach
        );
        assert_eq!(held_pose.right_paw_reach, 0.0);
        assert_eq!(held_pose.mouse_paw_reach, 0.0);
        assert_eq!(pet.last_left_key_id.as_deref(), Some("KeyJ"));

        // Release key -> lingers ~0.55s then smoothly tucks back around ~1.0s
        pet.on_key_up("KeyJ");
        pet.tick(0.48);
        assert!(
            pet.pose().left_paw_reach > 0.85,
            "paw should stay poised across ~0.55s post-key hover linger, got {}",
            pet.pose().left_paw_reach
        );
        for _ in 0..20 {
            pet.tick(0.03); // +0.60s => 1.08s total after key release
        }
        assert!(
            pet.pose().left_paw_reach < 0.08,
            "expected left paw to tuck back smoothly after 0.55s linger, got {}",
            pet.pose().left_paw_reach
        );

        // 2. Zero-delta cursor updates do NOT extend mouse paw; real movement smoothly reaches out
        pet.set_cursor_target(0.5, 0.5);
        pet.tick(0.10);
        assert_eq!(
            pet.pose().mouse_paw_reach,
            0.0,
            "unchanged cursor_target must keep mouse paw tucked"
        );

        pet.set_cursor_target(0.78, 0.32);
        for _ in 0..8 {
            pet.tick(1.0 / 30.0);
        }
        assert!(
            pet.pose().mouse_paw_reach > 0.85,
            "active mouse movement should smoothly extend mouse_paw_reach, got {}",
            pet.pose().mouse_paw_reach
        );

        // Holding mouse button keeps mouse paw extended; releasing lingers ~1.35s before tucking back
        pet.set_mouse_button_held(true);
        for _ in 0..30 {
            pet.tick(1.0 / 30.0); // 1.0s held
        }
        assert!(pet.pose().mouse_paw_reach > 0.95);

        pet.set_mouse_button_held(false);
        pet.tick(1.20);
        assert!(
            pet.pose().mouse_paw_reach > 0.85,
            "mouse paw should linger across ~1.35s post-mouse window, got {}",
            pet.pose().mouse_paw_reach
        );
        for _ in 0..24 {
            pet.tick(0.03); // +0.72s => 1.92s total after mouse release
        }
        assert!(
            pet.pose().mouse_paw_reach < 0.08,
            "expected mouse paw to tuck back smoothly after 1.35s mouse linger, got {}",
            pet.pose().mouse_paw_reach
        );

        // 3. Starting scruff drag while mouse paw is extended smoothly tucks mouse_paw_reach
        pet.on_mouse_click();
        pet.tick(0.08);
        assert!(pet.pose().mouse_paw_reach > 0.70);
        pet.on_drag_start();
        for _ in 0..18 {
            pet.tick(1.0 / 30.0);
        }
        assert!(
            pet.pose().mouse_paw_reach < 0.05,
            "scruff drag should smoothly clear mouse_paw_reach so release lands in rest tuck"
        );
    }

    #[test]
    fn pet_state_tail_key_modes_smart_edge_custom_and_off_route_strikes_deterministically() {
        use crate::profile::{KeyboardOrientation, TailKeyMode};

        // 1. Default "smart" mode: Enter & Space & multi-key busy typing trigger tail-key reach,
        // while ordinary single alpha keys ("KeyF", "KeyK") use forepaws!
        let mut smart_pet = PetState::new("calico");
        assert_eq!(smart_pet.tail_key_mode, TailKeyMode::Smart);
        assert_eq!(smart_pet.keyboard_orientation, KeyboardOrientation::Cat);

        smart_pet.on_key_down("KeyK", Some(PawSide::Right));
        smart_pet.tick(0.08);
        assert!(smart_pet.pose().left_paw_reach > 0.70);
        assert_eq!(smart_pet.pose().tail_key_reach, 0.0);
        smart_pet.on_key_up("KeyK");
        for _ in 0..40 {
            smart_pet.tick(1.0 / 30.0);
        }

        smart_pet.on_key_down("Enter", Some(PawSide::Right));
        smart_pet.tick(0.10);
        assert!(
            smart_pet.pose().tail_key_reach > 0.70,
            "smart mode should route Enter to tail-key strike, got {}",
            smart_pet.pose().tail_key_reach
        );
        assert_eq!(smart_pet.pose().right_paw_reach, 0.0);
        smart_pet.on_key_up("Enter");
        for _ in 0..35 {
            smart_pet.tick(1.0 / 30.0);
        }
        assert_eq!(smart_pet.pose().tail_key_reach, 0.0);

        // Busy 3rd-hand: holding left + right forepaw keys simultaneously routes a 3rd alpha key to tail!
        smart_pet.on_key_down("KeyF", Some(PawSide::Left));
        smart_pet.on_key_down("KeyJ", Some(PawSide::Right));
        smart_pet.on_key_down("KeyG", Some(PawSide::Left));
        smart_pet.tick(0.10);
        assert!(smart_pet.pose().left_paw_reach > 0.70);
        assert!(smart_pet.pose().right_paw_reach > 0.70);
        assert!(
            smart_pet.pose().tail_key_reach > 0.70,
            "3rd simultaneous key when both paws are held must trigger 3rd-hand tail"
        );

        // 2. "edge" mode: viewer-right edge keys trigger tail, center keys & WASD do NOT
        let mut edge_settings = ProfileSettings::default();
        edge_settings.set_tail_key_mode(TailKeyMode::Edge);
        edge_settings.set_keyboard_orientation_mode(KeyboardOrientation::Cat);
        let mut edge_pet = PetState::from_profile(&edge_settings);

        edge_pet.on_key_down("KeyA", Some(PawSide::Right)); // protected WASD!
        edge_pet.tick(0.08);
        assert_eq!(
            edge_pet.pose().tail_key_reach,
            0.0,
            "WASD must stay on forepaw even in edge mode"
        );
        edge_pet.on_key_up("KeyA");

        edge_pet.on_key_down("Escape", Some(PawSide::Right)); // viewer-right edge in cat mode!
        edge_pet.tick(0.10);
        assert!(
            edge_pet.pose().tail_key_reach > 0.70,
            "viewer-right edge key Esc should trigger tail in cat-facing edge mode"
        );

        // 3. "custom" mode: honors tailKeyIds (including "bs" <-> "Backspace" alias!)
        let mut custom_settings = ProfileSettings::default();
        custom_settings.set_tail_key_mode(TailKeyMode::Custom);
        custom_settings.set_tail_key_ids(vec!["bs".to_string(), "p".to_string()]);
        let mut custom_pet = PetState::from_profile(&custom_settings);

        custom_pet.on_key_down("Enter", Some(PawSide::Right)); // NOT in custom list
        custom_pet.tick(0.08);
        assert_eq!(custom_pet.pose().tail_key_reach, 0.0);
        custom_pet.on_key_up("Enter");

        custom_pet.on_key_down("Backspace", Some(PawSide::Right)); // matches "bs"!
        custom_pet.tick(0.10);
        assert!(custom_pet.pose().tail_key_reach > 0.70);

        // 4. "off" mode: never triggers tail-key participation
        let mut off_settings = ProfileSettings::default();
        off_settings.set_tail_key_mode(TailKeyMode::Off);
        let mut off_pet = PetState::from_profile(&off_settings);
        off_pet.on_key_down("Enter", Some(PawSide::Right));
        off_pet.on_key_down("Space", Some(PawSide::Left));
        off_pet.on_key_down("Escape", Some(PawSide::Right));
        off_pet.tick(0.10);
        assert_eq!(off_pet.pose().tail_key_reach, 0.0);
    }

    #[test]
    fn pet_state_screen_oriented_paws_respect_cat_and_viewer_modes_remap_on_switch_and_preserve_mouse_with_wasd(
    ) {
        // 1. Default KeyboardOrientation::Cat: WASD/F map to viewer-right arm; JKL map to viewer-left arm
        let mut pet = PetState::new("black");
        assert_eq!(pet.keyboard_orientation, KeyboardOrientation::Cat);

        pet.on_key_down("KeyF", Some(PawSide::Left));
        assert_eq!(pet.active_key_for_paw(PawSide::Right), Some("KeyF"));
        assert_eq!(pet.active_key_for_paw(PawSide::Left), None);
        pet.on_key_up("KeyF");

        pet.on_key_down("KeyJ", Some(PawSide::Right));
        assert_eq!(pet.active_key_for_paw(PawSide::Left), Some("KeyJ"));
        pet.on_key_up("KeyJ");

        // Settle timers & reach before gaming mouse + WASD check
        for _ in 0..40 {
            pet.tick(1.0 / 30.0);
        }

        // 2. Simultaneous mousing + pressing W/A/S/D in Cat mode keeps mouse_paw_hold_secs > 0.0
        // on viewer-left arm while viewer-right arm strikes WASD!
        pet.on_mouse_move(0.76, 0.34);
        pet.on_mouse_click();
        assert!(pet.rig.mouse_paw_hold_secs > 0.0);

        for wasd_key in ["KeyW", "KeyA", "KeyS", "KeyD"] {
            pet.on_key_down(wasd_key, Some(PawSide::Left));
            assert!(
                pet.rig.mouse_paw_hold_secs > 0.0,
                "pressing {wasd_key} in Cat mode must NOT cancel viewer-left mouse_paw_hold_secs"
            );
            assert_eq!(pet.active_key_for_paw(PawSide::Right), Some(wasd_key));
            pet.tick(0.08);
            let pose = pet.pose();
            assert!(
                pose.mouse_paw_reach > 0.70 && pose.right_paw_reach > 0.70,
                "expected simultaneous mouse_paw_reach ({}) and right_paw_reach ({}) on {wasd_key}",
                pose.mouse_paw_reach,
                pose.right_paw_reach
            );
            assert_eq!(pose.left_paw_reach, 0.0);
            pet.on_key_up(wasd_key);
            // Step past PAW_STRIKE_DURATION_SECS (0.18s) so next WASD tap uses viewer-right forepaw
            pet.tick(0.20);
            pet.on_mouse_move(0.74, 0.36);
        }

        // 3. Runtime orientation switch (Cat -> Viewer) clears last_*_key_id and remaps held keys
        let mut switch_pet = PetState::new("ragdoll");
        switch_pet.on_key_down("KeyL", Some(PawSide::Right));
        switch_pet.on_key_up("KeyL");
        assert_eq!(switch_pet.last_left_key_id.as_deref(), Some("KeyL"));

        // Hold "KeyF" while in Cat mode -> held on viewer-right paw
        switch_pet.on_key_down("KeyF", Some(PawSide::Left));
        assert_eq!(switch_pet.active_key_for_paw(PawSide::Right), Some("KeyF"));

        let mut viewer_settings = ProfileSettings::default();
        viewer_settings.set_keyboard_orientation_mode(KeyboardOrientation::Viewer);
        switch_pet.apply_profile(&viewer_settings);

        assert_eq!(switch_pet.keyboard_orientation, KeyboardOrientation::Viewer);
        assert_eq!(switch_pet.last_left_key_id, None);
        assert_eq!(switch_pet.last_right_key_id, None);
        assert_eq!(switch_pet.active_key_for_paw(PawSide::Left), Some("KeyF"));
        assert_eq!(switch_pet.active_key_for_paw(PawSide::Right), None);
        assert!(switch_pet.rig.left_paw_hold_secs > 0.0);
        switch_pet.on_key_up("KeyF");

        // 4. Viewer mode routes left-hand keys to viewer-left and right-hand keys to viewer-right
        switch_pet.on_key_down("KeyA", Some(PawSide::Left));
        assert_eq!(switch_pet.active_key_for_paw(PawSide::Left), Some("KeyA"));
        switch_pet.on_key_up("KeyA");

        switch_pet.on_key_down("KeyK", Some(PawSide::Right));
        assert_eq!(switch_pet.active_key_for_paw(PawSide::Right), Some("KeyK"));
        switch_pet.on_key_up("KeyK");
    }
}
