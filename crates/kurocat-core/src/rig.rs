//! Native deterministic `Spring1D`, `CatRig`, and renderer-agnostic `CatPose` (ADR 0008).
//!
//! Zero wall-clock globals (`Instant` / `SystemTime`) are used anywhere in this module;
//! all spring oscillations, deformable spine curves, scruff-shake dizzy spirals, 5 hit-zone
//! reactions, idle fidgets, and FPS pacing transitions are 100% deterministic functions of
//! `tick(dt_secs)`.

use std::f32::consts::{PI, TAU};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::animation::{
    advance_phase, blink_closure_from_phase, decay_timer, sanitize_dt, tail_sway_from_phase,
    ClickTarget, PawSide, PetExpression, BLINK_PERIOD_SECS, BLINK_WINDOW_SECS,
    CLICK_REACTION_DURATION_SECS, PAW_STRIKE_DURATION_SECS, TAIL_SWAY_HZ,
};

/// Canonical top Y anchor (ear-tip reference `t = 0.0`) in `315 x 330` design space.
pub const CANONICAL_CAT_TOP_Y: f32 = 64.0;

/// Canonical seated cat spine height (`t = 0.0..=1.0`, base at `y = 226.0`) in `315 x 330` design space.
pub const CANONICAL_CAT_HEIGHT: f32 = 162.0;

/// Idle seconds before stepping down from `Active` (30 Hz) to `Idle` (15 Hz).
pub const IDLE_PACING_ONSET_SECS: f32 = 2.4;

/// Uninterrupted idle seconds before entering deep-sleep loaf (`Sleep` 4 Hz).
pub const SLEEP_ONSET_SECS: f32 = 26.0;

/// Uninterrupted idle seconds before freezing deep sleep at `DeepSleepStatic` (0 Hz).
pub const DEEP_SLEEP_STATIC_ONSET_SECS: f32 = 80.0;

/// Duration of mouse-button click visual/spring pulse in seconds.
pub const MOUSE_CLICK_PULSE_SECS: f32 = 0.14;

/// Activity linger (seconds) before smoothly tucking a typing paw back to desk rest (~0.55s linger).
pub const KEYBOARD_PAW_HOLD_SECS: f32 = 0.55;

/// Smooth rebound lift duration (seconds) after releasing a long-held keycap (`0.08s`).
pub const PAW_RELEASE_LIFT_SECS: f32 = 0.08;

/// Activity linger (seconds) before smoothly tucking the mouse paw back to desk rest (~1.35s linger).
pub const MOUSE_PAW_HOLD_SECS: f32 = 1.35;

/// Activity linger (seconds) before smoothly retracting the 3rd-hand tail from a keycap (`0.45s` linger).
pub const TAIL_KEY_HOLD_SECS: f32 = 0.45;

/// Duration of one-shot tail-key pat windup/contact pulse in seconds.
pub const TAIL_PAT_DURATION_SECS: f32 = 0.16;

/// Duration of shake-to-dizzy spiral eyes in seconds.
pub const DIZZY_DURATION_SECS: f32 = 3.8;

/// Duration of playful `blep` tongue lingering after petting or chin scratching in seconds.
pub const BLEP_PETTING_DURATION_SECS: f32 = 1.85;

/// Official KuroCat 11-slice continuous pear-shaped chubby mochi silhouette half-width profile (`(t, half_width)`),
/// scaled `0.75x` from official `420 x 440` into canonical `315 x 330` design space
/// (thighs ~`1.22x` cheeks, soft full neck ~`0.87x` cheeks).
pub const BODY_SLICES: [(f32, f32); 11] = [
    (0.12, 36.75), // forehead / ear base (49 * 0.75)
    (0.21, 42.00), // expressive eye line (56 * 0.75)
    (0.30, 45.00), // chubby cheeks widest in head (60 * 0.75)
    (0.38, 39.00), // soft full neck ~0.87x cheeks (52 * 0.75)
    (0.47, 40.50), // upper chest (54 * 0.75)
    (0.57, 46.50), // mid chest (62 * 0.75)
    (0.68, 52.50), // plump belly (70 * 0.75)
    (0.79, 54.75), // widest soft pear thighs ~1.22x cheeks (73 * 0.75)
    (0.90, 51.75), // lower thigh curve (69 * 0.75)
    (0.97, 43.50), // tapers softly inward at base (58 * 0.75)
    (1.00, 34.50), // cozy bottom rest sitting solidly behind keyboard (46 * 0.75)
];

/// 240 Hz sub-stepped second-order damped harmonic oscillator (`Spring1D`).
///
/// Damping ratio `< 1.0` produces organic weight, follow-through, and overshoot
/// independent of caller frame rate.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Spring1D {
    pub x: f32,
    pub v: f32,
    pub hz: f32,
    pub damping: f32,
}

impl Default for Spring1D {
    fn default() -> Self {
        Self::new(0.0, 2.4, 0.72)
    }
}

impl Spring1D {
    /// Construct a `Spring1D` at `initial` position with frequency `hz` and damping ratio `damping`.
    #[inline]
    pub const fn new(initial: f32, hz: f32, damping: f32) -> Self {
        Self {
            x: initial,
            v: 0.0,
            hz,
            damping,
        }
    }

    /// Advance the oscillator toward `target` over `dt_secs` using 240 Hz sub-steps.
    pub fn step(&mut self, target: f32, dt_secs: f32) -> f32 {
        let dt = sanitize_dt(dt_secs).min(0.25);
        if dt == 0.0 || !target.is_finite() {
            return self.x;
        }
        let w = TAU * self.hz.max(0.05);
        let zeta = self.damping.max(0.02);
        let n = (dt * 240.0).ceil().max(1.0) as usize;
        let h = dt / (n as f32);
        for _ in 0..n {
            let acc = w * w * (target - self.x) - 2.0 * zeta * w * self.v;
            self.v += acc * h;
            self.x += self.v * h;
        }
        self.x
    }

    /// Add an instantaneous velocity impulse `dv` to the oscillator.
    #[inline]
    pub fn kick(&mut self, dv: f32) {
        if dv.is_finite() {
            self.v += dv;
        }
    }

    /// Snap the oscillator immediately to `val` with zero velocity.
    #[inline]
    pub fn set(&mut self, val: f32) {
        if val.is_finite() {
            self.x = val;
            self.v = 0.0;
        }
    }

    /// Returns `true` when position and velocity are within `(pos_eps, vel_eps)` of `target`.
    #[inline]
    pub fn is_settled(&self, target: f32, pos_eps: f32, vel_eps: f32) -> bool {
        (self.x - target).abs() <= pos_eps && self.v.abs() <= vel_eps
    }
}

/// Multi-tier frame pacing hint produced by [`CatRig`] to minimize idle/sleep CPU & battery usage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FpsPacingTier {
    /// Active typing, clicking, cursor tracking, dragging, reactions, or spring settling (~30 Hz).
    #[default]
    Active,
    /// Calm awake breathing & natural blink (~15 Hz).
    Idle,
    /// Deep-sleep loaf breathing (~4 Hz).
    Sleep,
    /// Uninterrupted deep sleep with settled springs (0 Hz static frame freeze until next input).
    DeepSleepStatic,
}

impl FpsPacingTier {
    /// Target frame interval for the daemon loop (`None` when frozen in [`Self::DeepSleepStatic`]).
    #[inline]
    pub const fn frame_interval(self) -> Option<Duration> {
        match self {
            Self::Active => Some(Duration::from_millis(33)),
            Self::Idle => Some(Duration::from_millis(66)),
            Self::Sleep => Some(Duration::from_millis(250)),
            Self::DeepSleepStatic => None,
        }
    }

    /// Approximate target frames per second (`0` when static).
    #[inline]
    pub const fn target_fps(self) -> u32 {
        match self {
            Self::Active => 30,
            Self::Idle => 15,
            Self::Sleep => 4,
            Self::DeepSleepStatic => 0,
        }
    }
}

/// Autonomous awake-idle micro-vignettes performed before entering deep-sleep loaf.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdleFidgetKind {
    SlowBlink,
    HeadTilt,
    EarFlick,
    Yawn,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct ActiveFidget {
    kind: IdleFidgetKind,
    elapsed_secs: f32,
    duration_secs: f32,
    side: f32,
}

impl ActiveFidget {
    #[inline]
    fn progress(&self) -> f32 {
        if self.duration_secs <= 0.0 {
            1.0
        } else {
            (self.elapsed_secs / self.duration_secs).clamp(0.0, 1.0)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
struct ShakeAxisTracker {
    dir: i8,
    opp_accum: f32,
    reversal_times: [f32; 3],
    reversal_count: u8,
}

impl ShakeAxisTracker {
    fn reset(&mut self) {
        *self = Self::default();
    }

    /// Feed a normalized drag velocity sample (`-2.8..=2.8`) at deterministic `now_secs`.
    /// Returns `true` when `>= 3` back-and-forth reversals occur within `2.4` seconds.
    fn record(&mut self, vel: f32, now_secs: f32) -> bool {
        let mag = vel.abs();
        if mag < 0.08 {
            return false;
        }
        let sign: i8 = if vel > 0.0 { 1 } else { -1 };
        if self.dir == 0 {
            self.opp_accum += mag;
            if self.opp_accum >= 0.80 {
                self.dir = sign;
                self.opp_accum = 0.0;
            }
            return false;
        }
        if sign == self.dir {
            self.opp_accum = (self.opp_accum - mag * 0.5).max(0.0);
            return false;
        }

        // Opposite-direction sweep!
        self.opp_accum += mag;
        if self.opp_accum < 1.15 {
            return false;
        }

        self.dir = sign;
        self.opp_accum = 0.0;

        // Prune timestamps older than 2.4s
        let mut fresh = [0.0_f32; 3];
        let mut count = 0_usize;
        let active_len = usize::from(self.reversal_count).min(self.reversal_times.len());
        for &ts in &self.reversal_times[..active_len] {
            if now_secs - ts <= 2.40 {
                fresh[count] = ts;
                count += 1;
            }
        }

        let last_ts = if count > 0 { fresh[count - 1] } else { -1000.0 };
        if now_secs - last_ts >= 0.035 {
            if count < 3 {
                fresh[count] = now_secs;
                count += 1;
            } else {
                fresh[0] = fresh[1];
                fresh[1] = fresh[2];
                fresh[2] = now_secs;
            }
        }

        let triggered = count >= 3;
        if triggered {
            // Keep last 2 so sustained shaking extends dizzy timer smoothly
            self.reversal_times = [fresh[1], fresh[2], 0.0];
            self.reversal_count = 2;
        } else {
            self.reversal_times = fresh;
            self.reversal_count = count as u8;
        }
        triggered
    }
}

/// Deterministic, renderer-agnostic animation posture consumed identically by 2D and 3D renderers.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CatPose {
    #[serde(default)]
    pub elapsed_secs: f32,
    pub spine_lean: f32,
    pub typing_sway: f32,
    pub hunch: f32,
    pub squash: f32,
    pub breath_phase: f32,
    pub breath_wave: f32,
    pub belly_swell: f32,
    pub sleep_amount: f32,
    pub yawn_amount: f32,
    pub scruff_amount: f32,
    pub scruff_swing: f32,
    pub head_tilt: f32,
    pub face_turn_x: f32,
    pub face_turn_y: f32,
    pub chin_lift: f32,
    pub ear_perk: f32,
    pub ear_twitch_left: f32,
    pub ear_twitch_right: f32,
    pub eye_gaze: [f32; 2],
    pub eyelid_closure: f32,
    pub pupil_dilation: f32,
    pub dizzy_amount: f32,
    pub dizzy_phase: f32,
    pub boop_sneeze_amount: f32,
    pub chin_scratch_amount: f32,
    pub head_pet_amount: f32,
    pub tail_yowl_amount: f32,
    #[serde(default)]
    pub blep_amount: f32,
    pub expression: PetExpression,
    pub left_paw_strike: f32,
    pub right_paw_strike: f32,
    #[serde(default)]
    pub left_paw_lift: f32,
    #[serde(default)]
    pub right_paw_lift: f32,
    #[serde(default)]
    pub left_paw_contact: f32,
    #[serde(default)]
    pub right_paw_contact: f32,
    #[serde(default)]
    pub left_paw_reach: f32,
    #[serde(default)]
    pub right_paw_reach: f32,
    #[serde(default)]
    pub mouse_paw_reach: f32,
    pub mouse_click_impulse: f32,
    pub paws_dangling: f32,
    pub tail_sway: f32,
    pub tail_recoil: f32,
    pub tail_flick: f32,
    #[serde(default)]
    pub tail_key_reach: f32,
    #[serde(default = "default_half")]
    pub tail_key_target_u: f32,
    #[serde(default = "default_half")]
    pub tail_key_target_v: f32,
    #[serde(default)]
    pub tail_key_cross_left: f32,
    #[serde(default)]
    pub tail_key_pat_impulse: f32,
    #[serde(default)]
    pub tag_swing_angle: f32,
    pub pacing: FpsPacingTier,
}

fn default_half() -> f32 {
    0.5
}

impl Default for CatPose {
    fn default() -> Self {
        Self {
            elapsed_secs: 0.0,
            spine_lean: 0.0,
            typing_sway: 0.0,
            hunch: 0.0,
            squash: 0.0,
            breath_phase: 0.0,
            breath_wave: 0.0,
            belly_swell: 1.0,
            sleep_amount: 0.0,
            yawn_amount: 0.0,
            scruff_amount: 0.0,
            scruff_swing: 0.0,
            head_tilt: 0.0,
            face_turn_x: 0.0,
            face_turn_y: 0.0,
            chin_lift: 0.0,
            ear_perk: 0.0,
            ear_twitch_left: 0.0,
            ear_twitch_right: 0.0,
            eye_gaze: [0.0, 0.0],
            eyelid_closure: 0.0,
            pupil_dilation: 1.0,
            dizzy_amount: 0.0,
            dizzy_phase: 0.0,
            boop_sneeze_amount: 0.0,
            chin_scratch_amount: 0.0,
            head_pet_amount: 0.0,
            tail_yowl_amount: 0.0,
            blep_amount: 0.0,
            expression: PetExpression::Neutral,
            left_paw_strike: 0.0,
            right_paw_strike: 0.0,
            left_paw_lift: 0.0,
            right_paw_lift: 0.0,
            left_paw_contact: 0.0,
            right_paw_contact: 0.0,
            left_paw_reach: 0.0,
            right_paw_reach: 0.0,
            mouse_paw_reach: 0.0,
            mouse_click_impulse: 0.0,
            paws_dangling: 0.0,
            tail_sway: 0.0,
            tail_recoil: 0.0,
            tail_flick: 0.0,
            tail_key_reach: 0.0,
            tail_key_target_u: 0.5,
            tail_key_target_v: 0.5,
            tail_key_cross_left: 0.0,
            tail_key_pat_impulse: 0.0,
            tag_swing_angle: 0.0,
            pacing: FpsPacingTier::Active,
        }
    }
}

/// Deformed 11-slice continuous mochi head-and-torso contour evaluated from [`CatPose`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MochiSilhouette {
    pub left_pts: [(f32, f32); 11],
    pub right_pts: [(f32, f32); 11],
    pub crown_pt: (f32, f32),
    pub base_pt: (f32, f32),
}

impl CatPose {
    /// Evaluate deformable spine point `(x, y)` at normalized vertical parameter `t`
    /// (`0.0` = ear tips, `1.0` = seated base) scaled to `(center_x, top_y, height)`.
    pub fn spine_point_in(&self, t: f32, center_x: f32, top_y: f32, height: f32) -> (f32, f32) {
        let tc = t.clamp(0.0, 1.0);
        let u = 1.0 - tc; // 0 at base, 1 at crown/ears
        let shear = u * u * (3.0 - 2.0 * u); // smoothstep grounded at seated base
        let scale_r = height.max(1.0) / CANONICAL_CAT_HEIGHT;

        let scruff_clamped = self.scruff_amount.clamp(0.0, 1.0);
        let scruff_swing_x =
            self.scruff_amount * self.scruff_swing * 13.5 * (tc - 0.14).max(0.0).powf(1.3);
        let lean_x = (self.spine_lean * 24.0 + self.typing_sway * 5.2) * shear + scruff_swing_x;

        let sway_dip_y = self.typing_sway.abs() * 1.5 * shear;
        let sleep_sink_y = self.sleep_amount * 9.2 * shear;
        let squash_dip_y = self.squash * 3.0 * shear;
        let yawn_lift_y = -(self.yawn_amount * 3.6 + self.tail_yowl_amount * 2.2) * shear;
        let chin_lift_y = -self.chin_lift * 4.0 * shear;
        // Zero at t = 1.0 when scruff_clamped == 0.0; lifts scruff & elongates dangling torso during drag!
        let scruff_lift_y = scruff_clamped * (-7.5 + (tc - 0.18) * 8.5);
        let lean_drop_y = self.spine_lean.abs() * 2.6 * shear;
        let hunch_y = (self.hunch * 5.2 + self.breath_wave * 1.0) * shear
            + sway_dip_y
            + sleep_sink_y
            + squash_dip_y
            + yawn_lift_y
            + chin_lift_y
            + scruff_lift_y
            + lean_drop_y;

        (
            center_x + lean_x * scale_r,
            top_y + tc * height + hunch_y * scale_r,
        )
    }

    /// Rotate a head-local offset `(lx, ly)` around `head_center` by `self.head_tilt`.
    #[inline]
    pub fn rotate_around_head(&self, head_center: (f32, f32), lx: f32, ly: f32) -> (f32, f32) {
        let (sin_a, cos_a) = self.head_tilt.sin_cos();
        (
            head_center.0 + lx * cos_a - ly * sin_a,
            head_center.1 + lx * sin_a + ly * cos_a,
        )
    }

    /// Evaluate all 11 deformed `BODY_SLICES` forming the continuous seamless mochi
    /// head-and-torso silhouette.
    pub fn silhouette_slices_in(
        &self,
        center_x: f32,
        top_y: f32,
        height: f32,
        width_scale: f32,
    ) -> MochiSilhouette {
        let scale_r = height.max(1.0) / CANONICAL_CAT_HEIGHT;
        let head_center = self.spine_point_in(0.24, center_x, top_y, height);
        let squash_torso_w = 1.0 + self.squash * 0.048;
        let squash_head_w = 1.0 + self.squash * 0.022;

        let mut left_pts = [(center_x, top_y); 11];
        let mut right_pts = [(center_x, top_y); 11];

        for (idx, &(t, base_hw)) in BODY_SLICES.iter().enumerate() {
            let sp = self.spine_point_in(t, center_x, top_y, height);
            let swell = if t > 0.45 {
                self.belly_swell * squash_torso_w
            } else {
                squash_head_w
            };
            let hw = base_hw * width_scale * swell * scale_r;

            if t <= 0.40 {
                let tilt_w = if t <= 0.30 {
                    1.0
                } else {
                    ((0.42 - t) / 0.12).clamp(0.0, 1.0)
                };
                let ang = self.head_tilt * tilt_w;
                let (sin_a, cos_a) = ang.sin_cos();
                let rel_y = sp.1 - head_center.1;
                let lx0 = sp.0 - hw - head_center.0;
                let rx0 = sp.0 + hw - head_center.0;
                left_pts[idx] = (
                    head_center.0 + lx0 * cos_a - rel_y * sin_a,
                    head_center.1 + lx0 * sin_a + rel_y * cos_a,
                );
                right_pts[idx] = (
                    head_center.0 + rx0 * cos_a - rel_y * sin_a,
                    head_center.1 + rx0 * sin_a + rel_y * cos_a,
                );
            } else {
                left_pts[idx] = (sp.0 - hw, sp.1);
                right_pts[idx] = (sp.0 + hw, sp.1);
            }
        }

        let crown_rel_y = self.spine_point_in(0.105, center_x, top_y, height).1 - head_center.1;
        let (sin_h, cos_h) = self.head_tilt.sin_cos();
        let crown_pt = (
            head_center.0 - crown_rel_y * sin_h,
            head_center.1 + crown_rel_y * cos_h,
        );
        let base_pt = self.spine_point_in(1.0, center_x, top_y, height);

        MochiSilhouette {
            left_pts,
            right_pts,
            crown_pt,
            base_pt,
        }
    }

    /// Evaluate the multi-mode cubic-Bezier tail control points `[p0, p1, p2, p3]`
    /// blending resting sway, tail-poke yowl recoil, sleepy loaf curl, and scruffed dangle.
    pub fn tail_bezier_in(&self, center_x: f32, top_y: f32, height: f32) -> [(f32, f32); 4] {
        self.tail_bezier_with_target_in(center_x, top_y, height, None)
    }

    /// Evaluate the multi-mode cubic-Bezier tail control points `[p0, p1, p2, p3]`, optionally
    /// blending into a dual-mode swan-neck / hip-wrap keyboard strike onto `kb_target` when
    /// `self.tail_key_reach > 0.0`.
    pub fn tail_bezier_with_target_in(
        &self,
        center_x: f32,
        top_y: f32,
        height: f32,
        kb_target: Option<(f32, f32)>,
    ) -> [(f32, f32); 4] {
        let scale_r = height.max(1.0) / CANONICAL_CAT_HEIGHT;
        let hip = self.spine_point_in(0.84, center_x, top_y, height);
        let sl = self.sleep_amount.clamp(0.0, 1.0);
        let sc = self.scruff_amount.clamp(0.0, 1.0);
        let yw = self.tail_yowl_amount.clamp(0.0, 1.0);

        let p0 = (
            hip.0 + 38.0 * scale_r,
            hip.1 + (3.0 + sl * 9.0 + sc * 5.0) * scale_r,
        );

        let sway = self.tail_sway * 0.72 * (1.0 - sl * 0.85);
        let recoil = self.tail_recoil;
        let flick = self.tail_flick;

        // 1. Resting & playful S-hook
        let mut cp1 = (p0.0 + 33.0 * scale_r, p0.1 + (2.0 - 6.5 * sway) * scale_r);
        let mut cp2 = (
            p0.0 + (57.0 + 6.5 * sway + 9.0 * recoil) * scale_r,
            p0.1 + (-30.0 + 12.0 * sway + 8.0 * recoil) * scale_r,
        );
        let mut end = (
            p0.0 + (47.0 + 11.5 * sway + 12.0 * recoil + 5.5 * flick) * scale_r,
            p0.1 + (-57.0 + 13.5 * sway - 7.5 * recoil.abs() + 8.5 * flick) * scale_r,
        );

        // 2. Sleepy loaf curl (tucks forward & low beside right hip)
        if sl > 0.005 {
            let sl_cp1 = (p0.0 + 28.0 * scale_r, p0.1 + 10.0 * scale_r);
            let sl_cp2 = (p0.0 + 36.0 * scale_r, p0.1 + 20.0 * scale_r);
            let sl_end = (p0.0 + 18.0 * scale_r, p0.1 + 19.0 * scale_r);
            cp1 = lerp_pt(cp1, sl_cp1, sl);
            cp2 = lerp_pt(cp2, sl_cp2, sl);
            end = lerp_pt(end, sl_end, sl);
        }

        // 3. Startled tail-poke yowl bristle (upright exclamation arch)
        if yw > 0.005 {
            let yw_cp1 = (p0.0 + 24.0 * scale_r, p0.1 - 16.0 * scale_r);
            let yw_cp2 = (
                p0.0 + (36.0 + 10.0 * recoil) * scale_r,
                p0.1 - 52.0 * scale_r,
            );
            let yw_end = (
                p0.0 + (30.0 + 14.0 * recoil) * scale_r,
                p0.1 - 74.0 * scale_r,
            );
            cp1 = lerp_pt(cp1, yw_cp1, yw * 0.75);
            cp2 = lerp_pt(cp2, yw_cp2, yw * 0.75);
            end = lerp_pt(end, yw_end, yw * 0.75);
        }

        // 4. Scruffed dangle (hangs lower & swings with drag pendulum inertia)
        if sc > 0.005 {
            let sw = self.scruff_swing * 13.5 * scale_r;
            let sc_cp1 = (p0.0 + 18.0 * scale_r + sw * 0.35, p0.1 + 15.0 * scale_r);
            let sc_cp2 = (p0.0 + 26.0 * scale_r + sw * 0.75, p0.1 + 28.0 * scale_r);
            let sc_end = (p0.0 + 18.0 * scale_r + sw, p0.1 + 36.0 * scale_r);
            cp1 = lerp_pt(cp1, sc_cp1, sc);
            cp2 = lerp_pt(cp2, sc_cp2, sc);
            end = lerp_pt(end, sc_end, sc);
        }

        // 5. Dual-mode swan-neck / hip-wrap 3rd-hand tail-key arc onto target keycap
        let reach = self.tail_key_reach.clamp(0.0, 1.0) * (1.0 - sc) * (1.0 - sl);
        if reach > 0.005 {
            if let Some((tx, ty)) = kb_target {
                let smooth_r = reach * reach * (3.0 - 2.0 * reach);
                let hover_lift =
                    (self.tail_key_pat_impulse.clamp(0.0, 1.0) * PI).sin() * 6.5 * scale_r;
                let pat_end = (tx, ty - 1.5 * scale_r - hover_lift);
                let max_edge_x = center_x + 137.0 * scale_r;

                // Near-right keys keep the iconic high swan-neck arch; far-left keys sweep smoothly
                // around the right hip and glide across the front keyboard deck.
                let near_cp1 = (
                    (p0.0 + 32.0 * scale_r)
                        .max(pat_end.0 + 22.0 * scale_r)
                        .min(max_edge_x),
                    p0.1 - 12.0 * scale_r - hover_lift * 0.35,
                );
                let near_cp2 = (
                    (p0.0 + 40.0 * scale_r)
                        .max(pat_end.0 + 31.0 * scale_r)
                        .min(max_edge_x),
                    ((p0.1 + pat_end.1) * 0.5 - 24.0 * scale_r - hover_lift * 0.55)
                        .min(p0.1 + 14.0 * scale_r),
                );

                let far_cp1 = (
                    (p0.0 + 40.0 * scale_r).min(max_edge_x),
                    p0.1 + 26.0 * scale_r - hover_lift * 0.25,
                );
                let far_cp2 = (
                    (p0.0 + pat_end.0) * 0.5 + 16.0 * scale_r,
                    (pat_end.1 - 15.0 * scale_r - hover_lift * 0.45).max(p0.1 + 18.0 * scale_r),
                );

                let cross = self.tail_key_cross_left.clamp(0.0, 1.0);
                let pat_cp1 = lerp_pt(near_cp1, far_cp1, cross);
                let pat_cp2 = lerp_pt(near_cp2, far_cp2, cross);

                cp1 = lerp_pt(cp1, pat_cp1, smooth_r);
                cp2 = lerp_pt(cp2, pat_cp2, smooth_r);
                end = lerp_pt(end, pat_end, smooth_r);
            }
        }

        [p0, cp1, cp2, end]
    }
}

#[inline]
fn lerp_pt(a: (f32, f32), b: (f32, f32), t: f32) -> (f32, f32) {
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
}

fn default_paw_reach_spring() -> Spring1D {
    Spring1D::new(0.0, 3.2, 0.90)
}

fn default_typing_sway_spring() -> Spring1D {
    Spring1D::new(0.0, 2.2, 0.78)
}

fn default_tag_swing_spring() -> Spring1D {
    Spring1D::new(0.0, 2.4, 0.36)
}

fn default_tail_uv() -> [f32; 2] {
    [0.5, 0.5]
}

fn step_paw_reach_spring(spring: &mut Spring1D, active: bool, is_dragging: bool, dt: f32) {
    if active {
        spring.hz = 6.8;
        spring.damping = 0.90;
        spring.step(1.0, dt);
    } else if is_dragging {
        spring.hz = 2.2;
        spring.damping = 0.92;
        spring.step(0.0, dt);
    } else {
        spring.hz = 2.5;
        spring.damping = 0.94;
        spring.step(0.0, dt);
    }
    if !active && spring.is_settled(0.0, 0.003, 0.02) {
        spring.set(0.0);
    }
}

/// Evaluate the 3-phase BongoCat `举手 → 按键 → 抬手` vertical tap envelope `(lift, contact)`
/// from normalized `strike_remaining` (`1.0 -> 0.0`), `key_held`, and normalized
/// `release_remaining` (`1.0 -> 0.0`).
#[inline]
pub fn paw_tap_envelope(
    strike_remaining: f32,
    key_held: bool,
    release_remaining: f32,
) -> (f32, f32) {
    let s = if strike_remaining.is_finite() {
        strike_remaining.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if s > 0.0 {
        let p = 1.0 - s;
        if p < 0.24 {
            let u = p / 0.24;
            let lift = 0.84 + 0.16 * (u * PI * 0.5).sin();
            (lift, 0.0)
        } else if p < 0.34 {
            let u = (p - 0.24) / 0.10;
            let t = u * u * (3.0 - 2.0 * u);
            (1.0 - t, t)
        } else if p < 0.62 {
            (0.0, 1.0)
        } else if key_held {
            (0.0, 0.88)
        } else {
            let u = ((p - 0.62) / 0.38).clamp(0.0, 1.0);
            let inv = 1.0 - u;
            let t = 1.0 - inv * inv;
            (0.70 * t, (1.0 - u * 2.5).max(0.0))
        }
    } else if key_held {
        (0.0, 0.80)
    } else if release_remaining.is_finite() && release_remaining > 0.0 {
        let u = 1.0 - release_remaining.clamp(0.0, 1.0);
        let inv = 1.0 - u;
        let t = 1.0 - inv * inv;
        (0.68 * t, (1.0 - u * 2.5).max(0.0))
    } else {
        (0.68, 0.0)
    }
}

/// Pure, deterministic, zero-wall-clock animation solver producing [`CatPose`] (ADR 0008).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CatRig {
    // 11 official 240Hz sub-stepped damped spring channels
    pub eye_x: Spring1D,
    pub eye_y: Spring1D,
    pub ear_perk: Spring1D,
    pub head_tilt: Spring1D,
    pub face_turn: Spring1D,
    pub spine_lean: Spring1D,
    pub hunch: Spring1D,
    pub squash: Spring1D,
    pub scruff: Spring1D,
    pub scruff_swing: Spring1D,
    pub tail_recoil: Spring1D,

    // Monotonic simulation timelines (zero wall-clock!)
    pub elapsed_secs: f32,
    pub idle_secs: f32,
    pub breath_phase: f32,
    pub blink_phase: f32,
    pub tail_sway_phase: f32,

    // Normalized cursor target ([0..1, 0..1])
    pub cursor_target: [f32; 2],

    // Typing / mouse / tail-key activity, 2nd-order sway, pendulum tag & ear twitches
    pub typing_energy: f32,
    pub typing_sway: f32,
    #[serde(default = "default_typing_sway_spring")]
    pub typing_sway_spring: Spring1D,
    #[serde(default = "default_tag_swing_spring")]
    pub tag_swing: Spring1D,
    pub left_paw_timer_secs: f32,
    pub right_paw_timer_secs: f32,
    #[serde(default)]
    pub left_paw_release_secs: f32,
    #[serde(default)]
    pub right_paw_release_secs: f32,
    pub mouse_click_timer_secs: f32,
    #[serde(default = "default_paw_reach_spring")]
    pub left_paw_reach: Spring1D,
    #[serde(default = "default_paw_reach_spring")]
    pub right_paw_reach: Spring1D,
    #[serde(default = "default_paw_reach_spring")]
    pub mouse_paw_reach: Spring1D,
    #[serde(default = "default_paw_reach_spring")]
    pub tail_key_reach: Spring1D,
    #[serde(default)]
    pub left_paw_hold_secs: f32,
    #[serde(default)]
    pub right_paw_hold_secs: f32,
    #[serde(default)]
    pub mouse_paw_hold_secs: f32,
    #[serde(default)]
    pub tail_key_hold_secs: f32,
    #[serde(default)]
    pub tail_pat_timer_secs: f32,
    #[serde(default = "default_tail_uv")]
    pub tail_key_uv: [f32; 2],
    #[serde(default = "default_tail_uv")]
    tail_key_desired_uv: [f32; 2],
    #[serde(default)]
    pub tail_key_cross_left: f32,
    #[serde(default)]
    left_key_held: bool,
    #[serde(default)]
    right_key_held: bool,
    #[serde(default)]
    mouse_button_held: bool,
    #[serde(default)]
    tail_key_held: bool,
    pub ear_twitch_left: f32,
    pub ear_twitch_right: f32,

    // 5 hit-zone micro-reaction timers
    pub boop_timer_secs: f32,
    pub chin_timer_secs: f32,
    pub tail_yowl_timer_secs: f32,
    pub head_pet_timer_secs: f32,
    #[serde(default)]
    pub blep_timer_secs: f32,

    // Scruff drag & rapid-shake dizzy spiral state
    pub is_dragging: bool,
    scruff_drag_vel_x: f32,
    shake_x: ShakeAxisTracker,
    shake_y: ShakeAxisTracker,
    shake_last_at_secs: f32,
    pub dizzy_timer_secs: f32,
    pub dizzy_amount: f32,
    pub dizzy_phase: f32,
    pub dizzy_wobble_phase: f32,

    // Last stepped spring targets for exact settled check across expressions & sleep
    last_ear_perk_target: f32,
    last_head_tilt_target: f32,
    last_hunch_target: f32,
    #[serde(default)]
    last_tag_swing_target: f32,
    #[serde(default)]
    paused: bool,

    // Continuous smoothed pupil dilation
    pub pupil_dilation: f32,

    // Autonomous idle fidgets & deep-sleep loaf
    fidget: Option<ActiveFidget>,
    next_fidget_idle_secs: f32,
    fidget_cycle_idx: u8,
    pub sleep_amount: f32,
    rng_state: u32,
}

impl Default for CatRig {
    fn default() -> Self {
        Self::new()
    }
}

impl CatRig {
    /// Construct a fresh `CatRig` seeded with official KuroCat spring `hz` / `damping` constants.
    pub fn new() -> Self {
        Self {
            eye_x: Spring1D::new(0.0, 9.5, 0.96),
            eye_y: Spring1D::new(0.0, 9.5, 0.96),
            ear_perk: Spring1D::new(0.0, 5.0, 0.52),
            head_tilt: Spring1D::new(0.0, 2.6, 0.68),
            face_turn: Spring1D::new(0.0, 2.9, 0.78),
            spine_lean: Spring1D::new(0.0, 1.9, 0.78),
            hunch: Spring1D::new(0.0, 2.0, 0.74),
            squash: Spring1D::new(0.0, 2.6, 0.62),
            scruff: Spring1D::new(0.0, 2.0, 0.90),
            scruff_swing: Spring1D::new(0.0, 2.7, 0.42),
            tail_recoil: Spring1D::new(0.0, 6.2, 0.46),

            elapsed_secs: 0.0,
            idle_secs: 0.0,
            breath_phase: 0.0,
            blink_phase: 0.0,
            tail_sway_phase: 0.0,

            cursor_target: [0.5, 0.5],

            typing_energy: 0.0,
            typing_sway: 0.0,
            typing_sway_spring: default_typing_sway_spring(),
            tag_swing: default_tag_swing_spring(),
            left_paw_timer_secs: 0.0,
            right_paw_timer_secs: 0.0,
            left_paw_release_secs: 0.0,
            right_paw_release_secs: 0.0,
            mouse_click_timer_secs: 0.0,
            left_paw_reach: default_paw_reach_spring(),
            right_paw_reach: default_paw_reach_spring(),
            mouse_paw_reach: default_paw_reach_spring(),
            tail_key_reach: default_paw_reach_spring(),
            left_paw_hold_secs: 0.0,
            right_paw_hold_secs: 0.0,
            mouse_paw_hold_secs: 0.0,
            tail_key_hold_secs: 0.0,
            tail_pat_timer_secs: 0.0,
            tail_key_uv: default_tail_uv(),
            tail_key_desired_uv: default_tail_uv(),
            tail_key_cross_left: 0.0,
            left_key_held: false,
            right_key_held: false,
            mouse_button_held: false,
            tail_key_held: false,
            ear_twitch_left: 0.0,
            ear_twitch_right: 0.0,

            boop_timer_secs: 0.0,
            chin_timer_secs: 0.0,
            tail_yowl_timer_secs: 0.0,
            head_pet_timer_secs: 0.0,
            blep_timer_secs: 0.0,

            is_dragging: false,
            scruff_drag_vel_x: 0.0,
            shake_x: ShakeAxisTracker::default(),
            shake_y: ShakeAxisTracker::default(),
            shake_last_at_secs: -1000.0,
            dizzy_timer_secs: 0.0,
            dizzy_amount: 0.0,
            dizzy_phase: 0.0,
            dizzy_wobble_phase: 0.0,

            last_ear_perk_target: 0.0,
            last_head_tilt_target: 0.0,
            last_hunch_target: 0.0,
            last_tag_swing_target: 0.0,
            paused: false,

            pupil_dilation: 1.0,

            fidget: None,
            next_fidget_idle_secs: 4.2,
            fidget_cycle_idx: 0,
            sleep_amount: 0.0,
            rng_state: 0x9E37_79B9,
        }
    }

    fn next_rand_u32(&mut self) -> u32 {
        let mut x = self.rng_state;
        if x == 0 {
            x = 0x9E37_79B9;
        }
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng_state = x;
        x
    }

    fn next_rand_bit(&mut self) -> bool {
        (self.next_rand_u32() & 1) != 0
    }

    fn wake_from_idle(&mut self) {
        self.idle_secs = 0.0;
        self.fidget = None;
        self.next_fidget_idle_secs = 4.2;
    }

    /// Currently running idle micro-vignette, if any.
    #[inline]
    pub fn active_fidget(&self) -> Option<IdleFidgetKind> {
        self.fidget.map(|f| f.kind)
    }

    /// Returns `true` when at least one mouse/trackpad button is held down.
    #[inline]
    pub fn is_mouse_button_held(&self) -> bool {
        self.mouse_button_held
    }

    fn springs_settled(&self) -> bool {
        let targets = self.desired_resting_targets();
        self.eye_x.is_settled(targets.0, 0.015, 0.08)
            && self.eye_y.is_settled(targets.1, 0.015, 0.08)
            && self
                .ear_perk
                .is_settled(self.last_ear_perk_target, 0.02, 0.10)
            && self
                .head_tilt
                .is_settled(self.last_head_tilt_target, 0.015, 0.08)
            && self.face_turn.is_settled(targets.2, 0.02, 0.08)
            && self.spine_lean.is_settled(targets.3, 0.02, 0.08)
            && self.hunch.is_settled(self.last_hunch_target, 0.02, 0.08)
            && self.squash.is_settled(0.0, 0.02, 0.08)
            && self.typing_sway_spring.is_settled(0.0, 0.015, 0.08)
            && self
                .tag_swing
                .is_settled(self.last_tag_swing_target, 0.015, 0.08)
            && self.scruff.is_settled(0.0, 0.02, 0.08)
            && self.scruff_swing.is_settled(0.0, 0.03, 0.10)
            && self.tail_recoil.is_settled(0.0, 0.02, 0.10)
            && self.left_paw_reach.is_settled(0.0, 0.015, 0.08)
            && self.right_paw_reach.is_settled(0.0, 0.015, 0.08)
            && self.mouse_paw_reach.is_settled(0.0, 0.015, 0.08)
            && self.tail_key_reach.is_settled(0.0, 0.015, 0.08)
    }

    /// Synchronize `paused` flag so resting spring targets immediately reflect pause/unpause.
    #[inline]
    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
        if paused {
            self.left_key_held = false;
            self.right_key_held = false;
            self.mouse_button_held = false;
            self.tail_key_held = false;
            self.left_paw_release_secs = 0.0;
            self.right_paw_release_secs = 0.0;
            self.left_paw_hold_secs = 0.0;
            self.right_paw_hold_secs = 0.0;
            self.mouse_paw_hold_secs = 0.0;
            self.tail_key_hold_secs = 0.0;
            self.tail_pat_timer_secs = 0.0;
            self.blep_timer_secs = 0.0;
        }
    }

    /// Clear any active tail-key hold and linger immediately (e.g. when `tailKeyMode` switches to `"off"`).
    #[inline]
    pub fn clear_tail_key(&mut self) {
        self.tail_key_held = false;
        self.tail_key_hold_secs = 0.0;
        self.tail_pat_timer_secs = 0.0;
    }

    /// Update whether at least one key assigned to the 3rd-hand tail is currently held down.
    #[inline]
    pub fn set_tail_key_held(&mut self, held: bool) {
        self.tail_key_held = held;
        if held && !self.paused && !self.is_dragging {
            self.wake_from_idle();
            self.tail_key_hold_secs = TAIL_KEY_HOLD_SECS;
        }
    }

    /// Update whether at least one key assigned to `paw` is currently held down.
    #[inline]
    pub fn set_key_held(&mut self, paw: PawSide, held: bool) {
        match paw {
            PawSide::Left => {
                let was_held = self.left_key_held;
                self.left_key_held = held;
                if held && !self.paused && !self.is_dragging {
                    self.wake_from_idle();
                    self.left_paw_release_secs = 0.0;
                    self.left_paw_hold_secs = KEYBOARD_PAW_HOLD_SECS;
                } else if !held
                    && was_held
                    && self.left_paw_timer_secs <= 0.0
                    && !self.paused
                    && !self.is_dragging
                {
                    self.left_paw_release_secs = PAW_RELEASE_LIFT_SECS;
                }
            }
            PawSide::Right => {
                let was_held = self.right_key_held;
                self.right_key_held = held;
                if held && !self.paused && !self.is_dragging {
                    self.wake_from_idle();
                    self.right_paw_release_secs = 0.0;
                    self.right_paw_hold_secs = KEYBOARD_PAW_HOLD_SECS;
                } else if !held
                    && was_held
                    && self.right_paw_timer_secs <= 0.0
                    && !self.paused
                    && !self.is_dragging
                {
                    self.right_paw_release_secs = PAW_RELEASE_LIFT_SECS;
                }
            }
        }
    }

    /// Update whether at least one global mouse/trackpad button is currently held down.
    #[inline]
    pub fn set_mouse_button_held(&mut self, held: bool) {
        self.mouse_button_held = held;
        if held && !self.paused && !self.is_dragging {
            self.wake_from_idle();
            self.mouse_paw_hold_secs = MOUSE_PAW_HOLD_SECS;
        }
    }

    #[inline]
    fn non_linear_screen_gaze(&self) -> (f32, f32, f32) {
        if self.paused {
            return (0.0, 0.0, 0.0);
        }
        let screen_dx = ((self.cursor_target[0] - 0.5) * 2.0).clamp(-1.0, 1.0);
        let screen_dy = ((self.cursor_target[1] - 0.5) * 2.0).clamp(-1.0, 1.0);
        let gx = (screen_dx * 1.15).tanh();
        let gy_scale = if screen_dy < 0.0 { 0.85 } else { 1.05 };
        let gy = (screen_dy * gy_scale).tanh();
        (gx, gy, screen_dx)
    }

    fn desired_resting_targets(&self) -> (f32, f32, f32, f32) {
        if self.paused {
            return (0.0, 0.0, 0.0, 0.0);
        }
        let awake = 1.0 - self.sleep_amount;
        let (gx, gy, _) = self.non_linear_screen_gaze();
        let lean = (gx * 0.16 * awake).clamp(-1.0, 1.0);
        let face_x = ((gx * 0.54 + lean * 0.36) * awake).clamp(-1.0, 1.0);
        (gx * awake, gy * awake, face_x, lean)
    }

    /// Current multi-tier FPS pacing hint (`Active` 30 Hz -> `Idle` 15 Hz -> `Sleep` 4 Hz -> `DeepSleepStatic`).
    pub fn pacing_tier(&self) -> FpsPacingTier {
        let has_transient = self.is_dragging
            || self.left_paw_timer_secs > 0.0
            || self.right_paw_timer_secs > 0.0
            || self.left_paw_release_secs > 0.0
            || self.right_paw_release_secs > 0.0
            || self.mouse_click_timer_secs > 0.0
            || self.tail_pat_timer_secs > 0.0
            || self.left_paw_hold_secs > 0.0
            || self.right_paw_hold_secs > 0.0
            || self.mouse_paw_hold_secs > 0.0
            || self.tail_key_hold_secs > 0.0
            || self.left_key_held
            || self.right_key_held
            || self.mouse_button_held
            || self.tail_key_held
            || self.boop_timer_secs > 0.0
            || self.chin_timer_secs > 0.0
            || self.tail_yowl_timer_secs > 0.0
            || self.head_pet_timer_secs > 0.0
            || self.dizzy_amount > 0.01
            || self.scruff.x > 0.02
            || self.fidget.is_some()
            || self.idle_secs < IDLE_PACING_ONSET_SECS;

        if has_transient || !self.springs_settled() {
            return FpsPacingTier::Active;
        }

        if self.idle_secs >= DEEP_SLEEP_STATIC_ONSET_SECS && self.sleep_amount >= 0.98 {
            FpsPacingTier::DeepSleepStatic
        } else if self.idle_secs >= SLEEP_ONSET_SECS && self.sleep_amount >= 0.92 {
            FpsPacingTier::Sleep
        } else {
            FpsPacingTier::Idle
        }
    }

    /// Record a keystroke strike on `paw`, driving calm squash, gentle hunch, 2nd-order sway,
    /// pendulum tag swing, and ~16% subtle ear twitch cadence.
    pub fn on_key_down(&mut self, paw: PawSide) {
        self.wake_from_idle();
        let side_sign = match paw {
            PawSide::Left => {
                self.left_paw_timer_secs = PAW_STRIKE_DURATION_SECS;
                self.left_paw_release_secs = 0.0;
                if !self.is_dragging {
                    self.left_paw_hold_secs = KEYBOARD_PAW_HOLD_SECS;
                    self.left_paw_reach.v = self.left_paw_reach.v.max(8.5);
                    if !self.mouse_button_held {
                        self.mouse_paw_hold_secs = 0.0;
                    }
                }
                -1.0
            }
            PawSide::Right => {
                self.right_paw_timer_secs = PAW_STRIKE_DURATION_SECS;
                self.right_paw_release_secs = 0.0;
                if !self.is_dragging {
                    self.right_paw_hold_secs = KEYBOARD_PAW_HOLD_SECS;
                    self.right_paw_reach.v = self.right_paw_reach.v.max(8.5);
                }
                1.0
            }
        };
        self.typing_energy = (self.typing_energy + 0.24).min(1.0);
        self.typing_sway_spring.kick(side_sign * 1.45);
        self.squash.kick(0.38);
        self.hunch.kick(0.42);
        self.head_tilt.kick(side_sign * 0.24);
        self.tag_swing.kick(side_sign * 0.55);

        let roll = self.next_rand_u32() % 100;
        if roll < 16 {
            if (roll & 1) == 0 {
                self.ear_twitch_left = 0.72;
            } else {
                self.ear_twitch_right = 0.72;
            }
        }
    }

    /// Record a 3rd-hand tail-key strike at screen-oriented keyboard coordinates `(target_u, target_v)`
    /// in `[0.0, 1.0] x [0.0, 1.0]`.
    pub fn on_tail_key_down(&mut self, target_u: f32, target_v: f32) {
        self.wake_from_idle();
        let u = if target_u.is_finite() {
            target_u.clamp(0.0, 1.0)
        } else {
            0.5
        };
        let v = if target_v.is_finite() {
            target_v.clamp(0.0, 1.0)
        } else {
            0.5
        };

        if !self.is_dragging {
            if self.tail_key_reach.x < 0.08 {
                self.tail_key_uv = [u, v];
                self.tail_key_cross_left = ((0.52 - u) / 0.36).clamp(0.0, 1.0);
            }
            self.tail_key_desired_uv = [u, v];
            self.tail_key_hold_secs = TAIL_KEY_HOLD_SECS;
            self.tail_key_reach.v = self.tail_key_reach.v.max(8.5);
            if self.tail_pat_timer_secs <= 0.02 {
                self.tail_pat_timer_secs = TAIL_PAT_DURATION_SECS;
            }
        }

        let tail_sign = if u >= 0.5 { 1.0 } else { -1.0 };
        self.typing_energy = (self.typing_energy + 0.22).min(1.0);
        self.typing_sway_spring.kick(tail_sign * 0.85);
        self.squash.kick(0.32);
        self.hunch.kick(0.28);
        self.head_tilt.kick(tail_sign * 0.16);
        self.tag_swing.kick(tail_sign * 0.38);
    }

    /// Record a global mouse/trackpad button click, driving tactile body squash and paw press.
    pub fn on_mouse_click(&mut self) {
        self.wake_from_idle();
        self.mouse_click_timer_secs = MOUSE_CLICK_PULSE_SECS;
        if !self.is_dragging {
            self.mouse_paw_hold_secs = MOUSE_PAW_HOLD_SECS;
            self.mouse_paw_reach.v = self.mouse_paw_reach.v.max(8.5);
            if !self.left_key_held {
                self.left_paw_hold_secs = 0.0;
            }
        }
        self.squash.kick(0.75);
        self.ear_perk.kick(0.85);
        self.tag_swing.kick(-0.42);
        if (self.next_rand_u32() % 100) < 28 {
            if self.next_rand_bit() {
                self.ear_twitch_left = 0.65;
            } else {
                self.ear_twitch_right = 0.65;
            }
        }
    }

    /// Record a physical mouse/trackpad motion update, refreshing mouse-follow body lean & paw reach.
    pub fn on_mouse_move(&mut self, nx: f32, ny: f32) {
        let cx = if nx.is_finite() {
            nx.clamp(0.0, 1.0)
        } else {
            0.5
        };
        let cy = if ny.is_finite() {
            ny.clamp(0.0, 1.0)
        } else {
            0.5
        };
        self.cursor_target = [cx, cy];
        if !self.is_dragging && !self.paused {
            self.wake_from_idle();
            self.mouse_paw_hold_secs = MOUSE_PAW_HOLD_SECS;
            if !self.left_key_held {
                self.left_paw_hold_secs = 0.0;
            }
        }
    }

    /// Update normalized cursor tracking target (`0.0..=1.0` on each axis).
    pub fn set_cursor_target(&mut self, nx: f32, ny: f32) {
        let cx = if nx.is_finite() {
            nx.clamp(0.0, 1.0)
        } else {
            0.5
        };
        let cy = if ny.is_finite() {
            ny.clamp(0.0, 1.0)
        } else {
            0.5
        };
        let delta = (cx - self.cursor_target[0]).hypot(cy - self.cursor_target[1]);
        self.cursor_target = [cx, cy];
        if delta > 0.002 && !self.is_dragging && !self.paused {
            self.mouse_paw_hold_secs = MOUSE_PAW_HOLD_SECS;
            if !self.left_key_held {
                self.left_paw_hold_secs = 0.0;
            }
        }
        if delta > 0.015 {
            self.wake_from_idle();
        }
    }

    /// Trigger an immediate natural eyelid blink.
    pub fn trigger_blink(&mut self) {
        let window_ratio = (BLINK_WINDOW_SECS / BLINK_PERIOD_SECS).clamp(0.01, 0.5);
        self.blink_phase = 1.0 - window_ratio;
    }

    /// Trigger one of the 5 interactive cat hit-zone reactions.
    pub fn trigger_hit_zone(&mut self, target: ClickTarget) {
        self.wake_from_idle();
        match target {
            ClickTarget::Nose => {
                // Nose boop sneeze: cross-eyed recoil -> > < sneeze pop!
                self.boop_timer_secs = CLICK_REACTION_DURATION_SECS;
                self.squash.kick(3.6);
                self.head_tilt.kick(1.1);
                self.ear_perk.kick(-3.0);
            }
            ClickTarget::Chin => {
                // Chin scratch: blissful chin lift, happy eyes, playful blep, floating hearts!
                self.chin_timer_secs = 1.15;
                self.blep_timer_secs = BLEP_PETTING_DURATION_SECS;
                self.head_tilt.kick(-0.78);
                self.ear_perk.kick(2.2);
                self.squash.kick(-1.25);
            }
            ClickTarget::Tail => {
                // Tail poke yowl: startled tail whip recoil, airplane ears, open yowl mouth!
                self.tail_yowl_timer_secs = CLICK_REACTION_DURATION_SECS;
                self.blep_timer_secs = 0.0;
                let dir = if self.next_rand_bit() { 1.0 } else { -1.0 };
                self.tail_recoil.kick(dir * 23.5);
                self.ear_perk.kick(-5.2);
                self.squash.kick(-3.0);
            }
            ClickTarget::Head => {
                // Head pet: happy squint, cozy head lean, warm purr bounce + cute blep!
                self.head_pet_timer_secs = 1.05;
                self.blep_timer_secs = BLEP_PETTING_DURATION_SECS;
                let dir = if self.next_rand_bit() { 1.0 } else { -1.0 };
                self.head_tilt.kick(dir * 1.25);
                self.squash.kick(2.5);
                self.ear_perk.kick(1.7);
            }
            ClickTarget::Body => {
                // Body tap: soft mochi bounce + playful ear twitch!
                self.squash.kick(4.6);
                if self.next_rand_bit() {
                    self.ear_twitch_left = 1.0;
                } else {
                    self.ear_twitch_right = 1.0;
                }
                self.trigger_blink();
            }
        }
    }

    /// Begin scruff-drag lift when an `Overlay Surface` drag crosses threshold.
    pub fn on_drag_start(&mut self) {
        let was_dragging = self.is_dragging;
        self.is_dragging = true;
        self.wake_from_idle();
        self.sleep_amount = 0.0;
        self.tail_yowl_timer_secs = 0.0;
        self.blep_timer_secs = 0.0;
        self.left_paw_release_secs = 0.0;
        self.right_paw_release_secs = 0.0;
        self.left_paw_hold_secs = 0.0;
        self.right_paw_hold_secs = 0.0;
        self.mouse_paw_hold_secs = 0.0;
        self.tail_key_hold_secs = 0.0;
        self.tail_pat_timer_secs = 0.0;
        if !was_dragging {
            self.shake_x.reset();
            self.shake_y.reset();
            self.shake_last_at_secs = -1000.0;
            let sign = if self.next_rand_bit() { 1.0 } else { -1.0 };
            self.scruff_swing.kick(sign * 0.85);
        }
    }

    /// Feed live surface drag velocity `(vx_px_per_sec, vy_px_per_sec)` in logical pixels/second.
    pub fn on_drag_move(&mut self, vx_px_per_sec: f32, vy_px_per_sec: f32) {
        if !self.is_dragging {
            self.on_drag_start();
        }
        self.wake_from_idle();
        let vx = if vx_px_per_sec.is_finite() {
            (vx_px_per_sec / 450.0).clamp(-2.8, 2.8)
        } else {
            0.0
        };
        let vy = if vy_px_per_sec.is_finite() {
            (vy_px_per_sec / 450.0).clamp(-2.8, 2.8)
        } else {
            0.0
        };

        self.scruff_drag_vel_x = self.scruff_drag_vel_x * 0.40 + vx * 0.60;
        self.scruff_swing.kick(-vx * 1.45);

        if self.elapsed_secs - self.shake_last_at_secs > 0.70 {
            self.shake_x.reset();
            self.shake_y.reset();
        }
        self.shake_last_at_secs = self.elapsed_secs;

        let trig_x = self.shake_x.record(vx, self.elapsed_secs);
        let trig_y = self.shake_y.record(vy, self.elapsed_secs);
        if trig_x || trig_y {
            self.dizzy_timer_secs = DIZZY_DURATION_SECS;
        }
    }

    /// End scruff-drag and trigger a soft landing bounce when dropped onto the desk.
    pub fn on_drag_end(&mut self) {
        let was_dragging = self.is_dragging;
        self.is_dragging = false;
        self.scruff_drag_vel_x = 0.0;
        self.shake_x.reset();
        self.shake_y.reset();
        self.wake_from_idle();
        if was_dragging && self.scruff.x > 0.22 {
            // Plump landing bounce!
            self.squash.kick(7.2);
            self.ear_perk.kick(2.4);
            if self.dizzy_timer_secs > 0.0 {
                self.dizzy_timer_secs = self.dizzy_timer_secs.max(2.6);
            }
        }
    }

    /// Advance all springs, reactions, shake-dizzy state, idle fidgets, and sleep transitions
    /// deterministically by `dt_secs` with zero wall-clock reads.
    pub fn tick(&mut self, dt_secs: f32, paused: bool, base_expression: PetExpression) {
        self.paused = paused;
        let dt = sanitize_dt(dt_secs);
        if dt == 0.0 {
            return;
        }

        let was_deep_sleep_static = !self.is_dragging
            && self.dizzy_timer_secs <= 0.0
            && self.idle_secs >= DEEP_SLEEP_STATIC_ONSET_SECS
            && self.sleep_amount >= 0.98
            && self.springs_settled();
        if !was_deep_sleep_static {
            self.elapsed_secs += dt;
        }
        if !self.is_dragging {
            self.idle_secs += dt;
        }

        // Decay short impulse timers
        decay_timer(&mut self.left_paw_timer_secs, dt);
        decay_timer(&mut self.right_paw_timer_secs, dt);
        decay_timer(&mut self.left_paw_release_secs, dt);
        decay_timer(&mut self.right_paw_release_secs, dt);
        decay_timer(&mut self.mouse_click_timer_secs, dt);
        decay_timer(&mut self.tail_pat_timer_secs, dt);
        decay_timer(&mut self.boop_timer_secs, dt);
        decay_timer(&mut self.chin_timer_secs, dt);
        decay_timer(&mut self.tail_yowl_timer_secs, dt);
        decay_timer(&mut self.head_pet_timer_secs, dt);
        decay_timer(&mut self.blep_timer_secs, dt);
        decay_timer(&mut self.dizzy_timer_secs, dt);

        if paused || self.is_dragging {
            self.left_paw_release_secs = 0.0;
            self.right_paw_release_secs = 0.0;
            self.left_paw_hold_secs = 0.0;
            self.right_paw_hold_secs = 0.0;
            self.mouse_paw_hold_secs = 0.0;
            self.tail_key_hold_secs = 0.0;
        } else {
            if self.left_key_held
                || self.right_key_held
                || self.mouse_button_held
                || self.tail_key_held
            {
                self.wake_from_idle();
            }
            if self.left_key_held {
                self.left_paw_hold_secs = KEYBOARD_PAW_HOLD_SECS;
            } else {
                decay_timer(&mut self.left_paw_hold_secs, dt);
            }
            if self.right_key_held {
                self.right_paw_hold_secs = KEYBOARD_PAW_HOLD_SECS;
            } else {
                decay_timer(&mut self.right_paw_hold_secs, dt);
            }
            if self.mouse_button_held {
                self.mouse_paw_hold_secs = MOUSE_PAW_HOLD_SECS;
            } else {
                decay_timer(&mut self.mouse_paw_hold_secs, dt);
            }
            if self.tail_key_held {
                self.tail_key_hold_secs = TAIL_KEY_HOLD_SECS;
            } else {
                decay_timer(&mut self.tail_key_hold_secs, dt);
            }
        }

        let want_left_reach =
            !paused && !self.is_dragging && (self.left_key_held || self.left_paw_hold_secs > 0.0);
        let want_right_reach =
            !paused && !self.is_dragging && (self.right_key_held || self.right_paw_hold_secs > 0.0);
        let want_mouse_reach = !paused
            && !self.is_dragging
            && (self.mouse_button_held || self.mouse_paw_hold_secs > 0.0);
        let want_tail_reach =
            !paused && !self.is_dragging && (self.tail_key_held || self.tail_key_hold_secs > 0.0);
        step_paw_reach_spring(
            &mut self.left_paw_reach,
            want_left_reach,
            self.is_dragging,
            dt,
        );
        step_paw_reach_spring(
            &mut self.right_paw_reach,
            want_right_reach,
            self.is_dragging,
            dt,
        );
        step_paw_reach_spring(
            &mut self.mouse_paw_reach,
            want_mouse_reach,
            self.is_dragging,
            dt,
        );
        step_paw_reach_spring(
            &mut self.tail_key_reach,
            want_tail_reach,
            self.is_dragging,
            dt,
        );

        let uv_follow = 1.0 - (-22.0 * dt).exp();
        self.tail_key_uv[0] += (self.tail_key_desired_uv[0] - self.tail_key_uv[0]) * uv_follow;
        self.tail_key_uv[1] += (self.tail_key_desired_uv[1] - self.tail_key_uv[1]) * uv_follow;
        let desired_cross_left = ((0.52 - self.tail_key_desired_uv[0]) / 0.36).clamp(0.0, 1.0);
        let cross_follow = 1.0 - (-9.0 * dt).exp();
        self.tail_key_cross_left += (desired_cross_left - self.tail_key_cross_left) * cross_follow;

        self.typing_energy *= (-3.2 * dt).exp();
        if self.typing_energy < 0.005 {
            self.typing_energy = 0.0;
        }
        self.typing_sway = self.typing_sway_spring.step(0.0, dt).clamp(-1.0, 1.0);
        if self.typing_sway_spring.is_settled(0.0, 0.003, 0.015) {
            self.typing_sway_spring.set(0.0);
            self.typing_sway = 0.0;
        }
        self.ear_twitch_left = (self.ear_twitch_left - dt * 5.6).max(0.0);
        self.ear_twitch_right = (self.ear_twitch_right - dt * 5.6).max(0.0);

        // Scruff & pendulum swing springs
        let scruff_target = if self.is_dragging { 1.0 } else { 0.0 };
        self.scruff.step(scruff_target, dt);
        let swing_target = if self.is_dragging {
            (-self.scruff_drag_vel_x * 1.05 + (self.elapsed_secs * 3.9).sin() * 0.42)
                .clamp(-2.0, 2.0)
        } else {
            0.0
        };
        self.scruff_swing.step(swing_target, dt);
        self.scruff_drag_vel_x *= (-5.5 * dt).exp();

        // Shake-to-dizzy spiral envelope & spin phase
        let dizzy_active = self.dizzy_timer_secs > 0.0;
        let dizzy_rate = if dizzy_active { 14.0 } else { 5.5 };
        let dizzy_target = if dizzy_active { 1.0 } else { 0.0 };
        self.dizzy_amount += (dizzy_target - self.dizzy_amount) * (1.0 - (-dizzy_rate * dt).exp());
        if !dizzy_active && self.dizzy_amount < 0.004 {
            self.dizzy_amount = 0.0;
        }
        if self.dizzy_amount > 0.004 {
            let spin_speed = 7.2 + self.dizzy_amount * 3.6 + self.scruff_swing.x.abs() * 2.1;
            self.dizzy_phase = (self.dizzy_phase + dt * spin_speed).rem_euclid(TAU);
            self.dizzy_wobble_phase = (self.dizzy_wobble_phase + dt * 4.4).rem_euclid(TAU);
        }

        // Deep-sleep loaf transition
        let want_sleep = !self.is_dragging
            && !dizzy_active
            && (self.idle_secs >= SLEEP_ONSET_SECS || base_expression == PetExpression::Sleepy);
        let sleep_target = if want_sleep { 1.0 } else { 0.0 };
        let sleep_rate = if sleep_target > self.sleep_amount {
            1.6
        } else {
            6.5
        };
        self.sleep_amount += (sleep_target - self.sleep_amount) * (1.0 - (-sleep_rate * dt).exp());
        if self.sleep_amount < 0.003 {
            self.sleep_amount = 0.0;
        } else if self.sleep_amount > 0.997 {
            self.sleep_amount = 1.0;
        }

        // Autonomous awake-idle fidget scheduler
        if self.is_dragging
            || dizzy_active
            || self.sleep_amount > 0.25
            || self.boop_timer_secs > 0.0
            || self.chin_timer_secs > 0.0
            || self.tail_yowl_timer_secs > 0.0
            || self.head_pet_timer_secs > 0.0
        {
            self.fidget = None;
        } else if let Some(mut active) = self.fidget {
            active.elapsed_secs += dt;
            if active.elapsed_secs >= active.duration_secs {
                self.fidget = None;
            } else {
                self.fidget = Some(active);
            }
        } else if self.idle_secs >= self.next_fidget_idle_secs && self.idle_secs < SLEEP_ONSET_SECS
        {
            let kind = match self.fidget_cycle_idx % 4 {
                0 => IdleFidgetKind::SlowBlink,
                1 => IdleFidgetKind::HeadTilt,
                2 => IdleFidgetKind::EarFlick,
                _ => IdleFidgetKind::Yawn,
            };
            self.fidget_cycle_idx = self.fidget_cycle_idx.wrapping_add(1);
            let duration_secs = match kind {
                IdleFidgetKind::SlowBlink => 1.15,
                IdleFidgetKind::HeadTilt => 1.80,
                IdleFidgetKind::EarFlick => 0.60,
                IdleFidgetKind::Yawn => 2.10,
            };
            let side = if self.next_rand_bit() { 1.0 } else { -1.0 };
            self.fidget = Some(ActiveFidget {
                kind,
                elapsed_secs: 0.0,
                duration_secs,
                side,
            });
            self.next_fidget_idle_secs = self.idle_secs + duration_secs + 3.4;
        }

        // Periodic breathing, blink, and tail sway phases (frozen once DeepSleepStatic settles)
        let freeze_cycles =
            self.idle_secs >= DEEP_SLEEP_STATIC_ONSET_SECS && self.sleep_amount >= 0.98;
        if !freeze_cycles {
            let breath_hz = 0.52 - self.sleep_amount * 0.20;
            self.breath_phase = advance_phase(self.breath_phase, breath_hz, dt);
            if self.sleep_amount < 0.85 {
                self.blink_phase = advance_phase(self.blink_phase, 1.0 / BLINK_PERIOD_SECS, dt);
            }
            let tail_hz = if paused {
                TAIL_SWAY_HZ * 0.5
            } else {
                TAIL_SWAY_HZ * (1.0 - self.sleep_amount * 0.65)
            };
            self.tail_sway_phase = advance_phase(self.tail_sway_phase, tail_hz, dt);
        }

        // Evaluate spring targets
        let awake = 1.0 - self.sleep_amount;
        let scruff_clamped = self.scruff.x.clamp(0.0, 1.0);
        let calm = awake * (1.0 - scruff_clamped);

        let (gx, gy, screen_dx) = self.non_linear_screen_gaze();

        let mut fidget_tilt = 0.0_f32;
        let mut fidget_perk = 0.0_f32;
        if let Some(f) = self.fidget {
            let u = f.progress();
            let bell = (u * PI).sin();
            match f.kind {
                IdleFidgetKind::SlowBlink => {}
                IdleFidgetKind::HeadTilt => {
                    fidget_tilt = f.side * 0.155 * bell;
                    fidget_perk = 0.24 * bell;
                }
                IdleFidgetKind::EarFlick => {
                    fidget_perk = 0.16 * bell;
                }
                IdleFidgetKind::Yawn => {
                    fidget_perk = -0.18 * bell;
                }
            }
        }

        // Dedicated mouse-follow body lean toward viewer-left mouse/trackpad (~18..24px natural lean!)
        let desired_lean = if paused {
            0.0
        } else if want_mouse_reach {
            let mouse_sweep_bias = screen_dx * 0.20;
            let base_mouse_lean = if want_right_reach { -0.54 } else { -0.94 };
            ((base_mouse_lean + mouse_sweep_bias) * calm).clamp(-1.2, 1.2)
        } else if self.tail_key_reach.x > 0.05 {
            let tail_dir = ((self.tail_key_uv[0] - 0.5) * 2.0).clamp(-1.0, 1.0);
            ((gx * 0.16 + tail_dir * 0.14 * self.tail_key_reach.x) * calm).clamp(-1.0, 1.0)
        } else {
            (gx * 0.16 * calm).clamp(-1.0, 1.0)
        };

        self.eye_x.step(gx * calm, dt);
        self.eye_y.step(gy * calm, dt);
        let lean_live = self.spine_lean.step(desired_lean, dt);
        let desired_face_turn =
            ((gx * 0.54 + lean_live * 0.36 + self.typing_sway * 0.22) * calm).clamp(-1.0, 1.0);
        self.face_turn.step(desired_face_turn, dt);

        let hunch_target = (self.typing_energy * 0.32 + scruff_clamped * 0.24) * awake;
        self.last_hunch_target = hunch_target;
        self.hunch.step(hunch_target, dt);
        self.squash.step(0.0, dt);
        self.tail_recoil.step(0.0, dt);

        let tag_target = if paused {
            0.0
        } else {
            (self.scruff_swing.x * scruff_clamped * 0.34
                - lean_live * 0.14
                - self.typing_sway * 0.18)
                .clamp(-0.42, 0.42)
        };
        self.last_tag_swing_target = tag_target;
        self.tag_swing.step(tag_target, dt);

        let tail_yowl_u =
            (self.tail_yowl_timer_secs / CLICK_REACTION_DURATION_SECS).clamp(0.0, 1.0);
        let head_pet_u = (self.head_pet_timer_secs / 1.05).clamp(0.0, 1.0);
        let chin_u = (self.chin_timer_secs / 1.15).clamp(0.0, 1.0);

        let expr_perk = match base_expression {
            PetExpression::Angry => -0.65,
            PetExpression::Surprised => 0.45,
            PetExpression::Happy | PetExpression::Love => 0.28,
            PetExpression::Sleepy => -0.22,
            _ => 0.0,
        };
        let desired_perk = expr_perk + fidget_perk + chin_u * 0.25 + head_pet_u * 0.18
            - tail_yowl_u * 0.72
            - scruff_clamped * 0.24
            - self.dizzy_amount * 0.28
            - self.sleep_amount * 0.18;
        self.last_ear_perk_target = desired_perk;
        self.ear_perk.step(desired_perk, dt);

        let scruff_tilt = -scruff_clamped * self.scruff_swing.x * 0.11;
        let dizzy_sway = if self.dizzy_amount > 0.01 {
            self.dizzy_wobble_phase.sin() * 0.14 * self.dizzy_amount
        } else {
            0.0
        };
        let desired_tilt = gx * 0.048 * calm
            + lean_live * 0.095
            + self.typing_sway * 0.12
            + fidget_tilt
            + scruff_tilt
            + dizzy_sway;
        self.last_head_tilt_target = desired_tilt;
        self.head_tilt.step(desired_tilt, dt);

        // Smooth continuous pupil dilation / contraction
        let desired_pupil = if tail_yowl_u > 0.2
            || base_expression == PetExpression::Angry
            || base_expression == PetExpression::Surprised
        {
            0.58
        } else if scruff_clamped > 0.3
            || chin_u > 0.2
            || head_pet_u > 0.2
            || base_expression == PetExpression::Love
        {
            1.25
        } else {
            1.0 + self.typing_energy * 0.08
        };
        self.pupil_dilation += (desired_pupil - self.pupil_dilation) * (1.0 - (-11.0 * dt).exp());
    }

    /// Snapshot the live renderer-agnostic [`CatPose`] for `base_expression`.
    pub fn pose(&self, base_expression: PetExpression) -> CatPose {
        let scruff_amount = self.scruff.x.clamp(0.0, 1.12);
        let scruff_clamped = scruff_amount.clamp(0.0, 1.0);

        let freeze_cycles =
            self.idle_secs >= DEEP_SLEEP_STATIC_ONSET_SECS && self.sleep_amount >= 0.98;
        let breath_wave = if freeze_cycles {
            0.0
        } else {
            (self.breath_phase * TAU).sin() * (1.0 + self.sleep_amount * 0.55)
        };
        let belly_swell =
            1.0 + 0.014 * breath_wave + 0.064 * self.sleep_amount - 0.10 * scruff_clamped;

        let mut slow_blink_close = 0.0_f32;
        let mut yawn_amount = 0.0_f32;
        let mut fidget_blep = 0.0_f32;
        let mut l_flick = 0.0_f32;
        let mut r_flick = 0.0_f32;
        let mut tail_flick = 0.0_f32;
        if let Some(f) = self.fidget {
            let u = f.progress();
            match f.kind {
                IdleFidgetKind::SlowBlink => {
                    slow_blink_close = 0.96 * (u * PI).sin();
                    fidget_blep = 0.92 * (u * PI).sin().clamp(0.0, 1.0);
                }
                IdleFidgetKind::Yawn => {
                    yawn_amount = (u * PI).sin();
                }
                IdleFidgetKind::EarFlick => {
                    let flick = ((u * PI * 3.0).sin() * (1.0 - u)).abs();
                    if f.side < 0.0 {
                        l_flick = flick;
                    } else {
                        r_flick = flick;
                    }
                    tail_flick = f.side * (u * TAU).sin() * 0.38;
                }
                IdleFidgetKind::HeadTilt => {
                    tail_flick = f.side * (u * TAU).sin() * 0.52;
                    fidget_blep = 0.85 * (u * PI).sin().clamp(0.0, 1.0);
                }
            }
        }

        let natural_blink = blink_closure_from_phase(self.blink_phase);
        let eyelid_closure = natural_blink
            .max(slow_blink_close)
            .max(self.sleep_amount)
            .clamp(0.0, 1.0);

        let boop_sneeze_amount =
            (self.boop_timer_secs / CLICK_REACTION_DURATION_SECS).clamp(0.0, 1.0);
        let chin_scratch_amount = (self.chin_timer_secs / 1.15).clamp(0.0, 1.0);
        let tail_yowl_amount =
            (self.tail_yowl_timer_secs / CLICK_REACTION_DURATION_SECS).clamp(0.0, 1.0);
        let head_pet_amount = (self.head_pet_timer_secs / 1.05).clamp(0.0, 1.0);

        let blep_from_petting = if self.blep_timer_secs > 0.0 {
            let elapsed_blep = (BLEP_PETTING_DURATION_SECS - self.blep_timer_secs)
                .clamp(0.0, BLEP_PETTING_DURATION_SECS);
            let fade_in = (elapsed_blep / 0.14).clamp(0.0, 1.0);
            let fade_out = (self.blep_timer_secs / 0.34).clamp(0.0, 1.0);
            let fi = fade_in * fade_in * (3.0 - 2.0 * fade_in);
            let fo = fade_out * fade_out * (3.0 - 2.0 * fade_out);
            fi * fo
        } else {
            0.0
        };
        let blep_from_expr = match base_expression {
            PetExpression::Wink => 0.90,
            PetExpression::Love => 0.68,
            _ => 0.0,
        };
        let raw_blep = blep_from_petting.max(fidget_blep).max(blep_from_expr);
        let blep_amount = if raw_blep <= 0.0
            || yawn_amount > 0.03
            || tail_yowl_amount > 0.03
            || matches!(
                base_expression,
                PetExpression::Angry | PetExpression::Surprised
            ) {
            0.0
        } else {
            let calm_gate = (1.0 - (boop_sneeze_amount / 0.35).clamp(0.0, 1.0))
                * (1.0 - (scruff_clamped / 0.25).clamp(0.0, 1.0))
                * (1.0 - (self.dizzy_amount / 0.25).clamp(0.0, 1.0))
                * (1.0 - ((self.sleep_amount - 0.65) / 0.25).clamp(0.0, 1.0));
            (raw_blep * calm_gate).clamp(0.0, 1.0)
        };

        let chin_lift = (chin_scratch_amount * PI * 0.5).sin().clamp(0.0, 1.0);
        let pupil_dilation = self.pupil_dilation.clamp(0.5, 1.35);

        // Recovery head-shake during final 0.42s of dizzy recovery
        let recovery_shake = if !self.is_dragging
            && self.dizzy_amount > 0.12
            && self.dizzy_timer_secs > 0.0
            && self.dizzy_timer_secs < 0.42
        {
            let rem_u = self.dizzy_timer_secs / 0.42;
            ((1.0 - rem_u) * PI * 6.0).sin() * 0.15 * rem_u
        } else {
            0.0
        };

        let left_paw_strike = (self.left_paw_timer_secs / PAW_STRIKE_DURATION_SECS).clamp(0.0, 1.0);
        let right_paw_strike =
            (self.right_paw_timer_secs / PAW_STRIKE_DURATION_SECS).clamp(0.0, 1.0);
        let left_release_rem = (self.left_paw_release_secs / PAW_RELEASE_LIFT_SECS).clamp(0.0, 1.0);
        let right_release_rem =
            (self.right_paw_release_secs / PAW_RELEASE_LIFT_SECS).clamp(0.0, 1.0);
        let (left_paw_lift, left_paw_contact) =
            paw_tap_envelope(left_paw_strike, self.left_key_held, left_release_rem);
        let (right_paw_lift, right_paw_contact) =
            paw_tap_envelope(right_paw_strike, self.right_key_held, right_release_rem);
        let mouse_click_impulse =
            (self.mouse_click_timer_secs / MOUSE_CLICK_PULSE_SECS).clamp(0.0, 1.0);

        let tail_sway = if freeze_cycles {
            0.0
        } else {
            tail_sway_from_phase(self.tail_sway_phase)
        };

        let tail_key_pat_impulse =
            (self.tail_pat_timer_secs / TAIL_PAT_DURATION_SECS).clamp(0.0, 1.0);

        CatPose {
            elapsed_secs: self.elapsed_secs,
            spine_lean: self.spine_lean.x.clamp(-1.2, 1.2),
            typing_sway: self.typing_sway,
            hunch: self.hunch.x.clamp(-0.2, 1.2),
            squash: self.squash.x.clamp(-0.75, 1.25),
            breath_phase: self.breath_phase,
            breath_wave,
            belly_swell,
            sleep_amount: self.sleep_amount,
            yawn_amount,
            scruff_amount,
            scruff_swing: self.scruff_swing.x.clamp(-2.2, 2.2),
            head_tilt: (self.head_tilt.x + recovery_shake).clamp(-0.65, 0.65),
            face_turn_x: self.face_turn.x.clamp(-1.0, 1.0),
            face_turn_y: (self.eye_y.x * 0.45).clamp(-1.0, 1.0),
            chin_lift,
            ear_perk: self.ear_perk.x.clamp(-1.1, 1.25),
            ear_twitch_left: (self.ear_twitch_left + l_flick).clamp(0.0, 1.0),
            ear_twitch_right: (self.ear_twitch_right + r_flick).clamp(0.0, 1.0),
            eye_gaze: [self.eye_x.x.clamp(-1.0, 1.0), self.eye_y.x.clamp(-1.0, 1.0)],
            eyelid_closure,
            pupil_dilation,
            dizzy_amount: self.dizzy_amount.clamp(0.0, 1.0),
            dizzy_phase: self.dizzy_phase,
            boop_sneeze_amount,
            chin_scratch_amount,
            head_pet_amount,
            tail_yowl_amount,
            blep_amount,
            expression: base_expression,
            left_paw_strike,
            right_paw_strike,
            left_paw_lift,
            right_paw_lift,
            left_paw_contact,
            right_paw_contact,
            left_paw_reach: self.left_paw_reach.x.clamp(0.0, 1.0),
            right_paw_reach: self.right_paw_reach.x.clamp(0.0, 1.0),
            mouse_paw_reach: self.mouse_paw_reach.x.clamp(0.0, 1.0),
            mouse_click_impulse,
            paws_dangling: scruff_clamped * scruff_clamped * (3.0 - 2.0 * scruff_clamped),
            tail_sway,
            tail_recoil: self.tail_recoil.x.clamp(-2.2, 2.2),
            tail_flick,
            tail_key_reach: self.tail_key_reach.x.clamp(0.0, 1.0),
            tail_key_target_u: self.tail_key_uv[0].clamp(0.0, 1.0),
            tail_key_target_v: self.tail_key_uv[1].clamp(0.0, 1.0),
            tail_key_cross_left: self.tail_key_cross_left.clamp(0.0, 1.0),
            tail_key_pat_impulse,
            tag_swing_angle: self.tag_swing.x.clamp(-0.48, 0.48),
            pacing: self.pacing_tier(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spring1d_exhibits_underdamped_overshoot_and_240hz_timestep_invariance() {
        // Underdamped ear-perk spring (hz = 5.2, damping = 0.36) stepping from 0 -> 1 must overshoot > 1.15
        let mut s_30hz = Spring1D::new(0.0, 5.2, 0.36);
        let mut s_120hz = Spring1D::new(0.0, 5.2, 0.36);
        let mut peak = 0.0_f32;

        for _ in 0..30 {
            let x = s_30hz.step(1.0, 1.0 / 30.0);
            peak = peak.max(x);
            for _ in 0..4 {
                s_120hz.step(1.0, 1.0 / 120.0);
            }
        }

        assert!(
            peak > 1.15,
            "expected underdamped overshoot > 1.15, got {peak}"
        );
        // 240Hz sub-stepping makes 30Hz and 120Hz callers converge to nearly identical values
        assert!(
            (s_30hz.x - s_120hz.x).abs() < 1e-3,
            "expected sub-stepped invariance: 30hz={} vs 120hz={}",
            s_30hz.x,
            s_120hz.x
        );
        assert!(s_30hz.is_settled(1.0, 0.03, 0.25));

        // Resists NaN / negative dt without corrupting state
        let before = s_30hz.x;
        assert_eq!(s_30hz.step(1.0, -0.5), before);
        assert_eq!(s_30hz.step(1.0, f32::NAN), before);
    }

    #[test]
    fn cat_rig_typing_mouse_clicks_and_cursor_drive_squash_parallax_and_gaze() {
        let mut rig = CatRig::new();
        let rest = rig.pose(PetExpression::Neutral);

        // Keystroke kicks calm typing squash, hunch, paw strike, and 2nd-order sway
        rig.on_key_down(PawSide::Left);
        assert_eq!(
            rig.typing_sway, 0.0,
            "2nd-order damped typing_sway must not snap discontinuously at t = 0"
        );
        rig.tick(0.04, false, PetExpression::Neutral);
        let typed = rig.pose(PetExpression::Neutral);
        assert!(
            typed.squash > 0.008 && typed.squash < 0.06,
            "expected gentle calm typing squash (dialed down to ~0.38 kick), got {}",
            typed.squash
        );
        assert!(
            typed.hunch > 0.008 && typed.hunch < 0.08,
            "expected gentle forward typing hunch (~0.42 kick), got {}",
            typed.hunch
        );
        assert!(typed.left_paw_strike > 0.5);
        assert!(
            typed.tag_swing_angle.abs() > 0.005,
            "expected collar fish tag pendulum swing on keystroke, got {}",
            typed.tag_swing_angle
        );

        // Deterministic ~16% subtle ear twitch cadence across 50 keystrokes (not 100% frantic flapping!)
        let mut cadence_rig = CatRig::new();
        let mut twitch_triggers = 0_usize;
        for i in 0..50 {
            cadence_rig.ear_twitch_left = 0.0;
            cadence_rig.ear_twitch_right = 0.0;
            cadence_rig.on_key_down(if i % 2 == 0 {
                PawSide::Left
            } else {
                PawSide::Right
            });
            if cadence_rig.ear_twitch_left > 0.0 || cadence_rig.ear_twitch_right > 0.0 {
                twitch_triggers += 1;
            }
        }
        assert!(
            (3..=16).contains(&twitch_triggers),
            "expected ~16% deterministic ear twitch cadence across 50 keys, got {twitch_triggers}/50"
        );

        // Global mouse click drives mouse_click_impulse and squash bounce
        rig.on_mouse_click();
        rig.tick(0.03, false, PetExpression::Neutral);
        let clicked = rig.pose(PetExpression::Neutral);
        assert!(clicked.mouse_click_impulse > 0.5);

        // Moving cursor drives tanh(1.15 * dx) non-linear eye gaze and dedicated mouse-follow
        // body lean toward the mouse/trackpad on viewer-left (~18..24px natural lean!)
        let mut mouse_rig = CatRig::new();
        mouse_rig.set_cursor_target(0.95, 0.15);
        for _ in 0..24 {
            mouse_rig.tick(1.0 / 30.0, false, PetExpression::Neutral);
        }
        let tracked = mouse_rig.pose(PetExpression::Neutral);
        let expected_tanh_gx = (0.90_f32 * 1.15).tanh();
        assert!(
            (tracked.eye_gaze[0] - expected_tanh_gx).abs() < 0.06,
            "expected tanh(1.15 * dx) rightward gaze (~{expected_tanh_gx:.3}), got {:?}",
            tracked.eye_gaze
        );
        assert!(
            tracked.eye_gaze[1] < -0.3,
            "expected upward gaze, got {:?}",
            tracked.eye_gaze
        );
        assert!(
            tracked.spine_lean < -0.55,
            "expected dedicated torso lean toward viewer-left mouse/trackpad while mousing, got {}",
            tracked.spine_lean
        );

        // Spine deforms smoothly from base (fixed at center_x) up to head (~18..24px lean toward mouse at centered cursor)
        let mut center_mouse_rig = CatRig::new();
        center_mouse_rig.on_mouse_click();
        for _ in 0..26 {
            center_mouse_rig.tick(1.0 / 30.0, false, PetExpression::Neutral);
        }
        let center_mousing = center_mouse_rig.pose(PetExpression::Neutral);
        let base =
            center_mousing.spine_point_in(1.0, 164.0, CANONICAL_CAT_TOP_Y, CANONICAL_CAT_HEIGHT);
        let head =
            center_mousing.spine_point_in(0.24, 164.0, CANONICAL_CAT_TOP_Y, CANONICAL_CAT_HEIGHT);
        let rest_head = rest.spine_point_in(0.24, 164.0, CANONICAL_CAT_TOP_Y, CANONICAL_CAT_HEIGHT);
        assert!(
            (base.0 - 164.0).abs() < 1e-3,
            "seated base must stay grounded at 164.0"
        );
        let mouse_lean_px = rest_head.0 - head.0;
        assert!(
            (18.0..=24.0).contains(&mouse_lean_px),
            "expected ~18..24px natural mouse-follow head/torso lean toward mouse/trackpad, got {mouse_lean_px}"
        );
        assert!(
            center_mousing.head_tilt < -0.04 && center_mousing.face_turn_x < -0.15,
            "expected subtle head roll & yaw toward mouse/trackpad, got tilt={}, yaw={}",
            center_mousing.head_tilt,
            center_mousing.face_turn_x
        );
    }

    #[test]
    fn cat_rig_scruff_drag_dangles_shakes_into_dizzy_spirals_and_bounces_on_landing() {
        // 1. Smooth unidirectional drag dangles & swings WITHOUT false-triggering dizzy
        let mut smooth_rig = CatRig::new();
        smooth_rig.on_drag_start();
        for _ in 0..12 {
            smooth_rig.on_drag_move(650.0, 0.0);
            smooth_rig.tick(1.0 / 30.0, false, PetExpression::Neutral);
        }
        let dangling = smooth_rig.pose(PetExpression::Neutral);
        assert!(
            dangling.scruff_amount > 0.6,
            "expected scruff lift, got {}",
            dangling.scruff_amount
        );
        assert!(
            dangling.paws_dangling > 0.6,
            "expected dangling paws, got {}",
            dangling.paws_dangling
        );
        assert!(
            dangling.scruff_swing.abs() > 0.15,
            "expected pendulum swing, got {}",
            dangling.scruff_swing
        );
        assert_eq!(
            dangling.dizzy_amount, 0.0,
            "unidirectional drag must not trigger dizzy spirals"
        );

        // Releasing drag from scruffed height produces soft landing squash bounce
        smooth_rig.on_drag_end();
        let mut peak_landing_squash = 0.0_f32;
        for _ in 0..10 {
            smooth_rig.tick(1.0 / 30.0, false, PetExpression::Neutral);
            peak_landing_squash =
                peak_landing_squash.max(smooth_rig.pose(PetExpression::Neutral).squash);
        }
        assert!(
            peak_landing_squash > 0.18,
            "expected soft landing squash bounce > 0.18, got {peak_landing_squash}"
        );

        // 2. Rapid back-and-forth shaking (>= 3 reversals) triggers spinning dizzy spirals
        let mut shake_rig = CatRig::new();
        shake_rig.on_drag_start();
        for dir in [1.0_f32, -1.0, 1.0, -1.0, 1.0] {
            for _ in 0..3 {
                shake_rig.on_drag_move(dir * 1200.0, 0.0);
                shake_rig.tick(0.03, false, PetExpression::Neutral);
            }
        }
        let dizzy1 = shake_rig.pose(PetExpression::Neutral);
        assert!(
            dizzy1.dizzy_amount > 0.65,
            "expected rapid shake to trigger dizzy spirals, got {}",
            dizzy1.dizzy_amount
        );
        shake_rig.tick(0.10, false, PetExpression::Neutral);
        let dizzy2 = shake_rig.pose(PetExpression::Neutral);
        assert_ne!(
            dizzy1.dizzy_phase, dizzy2.dizzy_phase,
            "dizzy spiral phase must spin"
        );
    }

    #[test]
    fn cat_rig_five_hit_zones_produce_distinct_micro_expressions() {
        // 1. Nose boop sneeze
        let mut nose_rig = CatRig::new();
        nose_rig.trigger_hit_zone(ClickTarget::Nose);
        nose_rig.tick(0.05, false, PetExpression::Neutral);
        assert!(nose_rig.pose(PetExpression::Neutral).boop_sneeze_amount > 0.7);

        // 2. Chin scratch hearts & chin lift
        let mut chin_rig = CatRig::new();
        chin_rig.trigger_hit_zone(ClickTarget::Chin);
        chin_rig.tick(0.10, false, PetExpression::Neutral);
        let chin_pose = chin_rig.pose(PetExpression::Neutral);
        assert!(chin_pose.chin_scratch_amount > 0.6);
        assert!(chin_pose.chin_lift > 0.3);

        // 3. Tail poke yowl & tail recoil
        let mut tail_rig = CatRig::new();
        tail_rig.trigger_hit_zone(ClickTarget::Tail);
        tail_rig.tick(0.05, false, PetExpression::Neutral);
        let tail_pose = tail_rig.pose(PetExpression::Neutral);
        assert!(tail_pose.tail_yowl_amount > 0.7);
        assert!(tail_pose.tail_recoil.abs() > 0.15);
        assert!(
            tail_pose.ear_perk < -0.05,
            "expected startled airplane ears on tail poke"
        );

        // 4. Head pet happy squint
        let mut head_rig = CatRig::new();
        head_rig.trigger_hit_zone(ClickTarget::Head);
        head_rig.tick(0.10, false, PetExpression::Neutral);
        let head_pose = head_rig.pose(PetExpression::Neutral);
        assert!(head_pose.head_pet_amount > 0.6);

        // 5. Body tap bounce & ear twitch
        let mut body_rig = CatRig::new();
        body_rig.trigger_hit_zone(ClickTarget::Body);
        body_rig.tick(0.05, false, PetExpression::Neutral);
        let body_pose = body_rig.pose(PetExpression::Neutral);
        assert!(body_pose.squash > 0.10);
        assert!(body_pose.ear_twitch_left > 0.0 || body_pose.ear_twitch_right > 0.0);
    }

    #[test]
    fn cat_rig_performs_deterministic_idle_fidgets_deep_sleep_loaf_and_3_tier_fps_pacing() {
        let mut rig_a = CatRig::new();
        let mut rig_b = CatRig::new();

        // Starts in Active (30Hz)
        assert_eq!(rig_a.pacing_tier(), FpsPacingTier::Active);

        let mut saw_slow_blink = false;
        let mut saw_head_tilt = false;
        let mut saw_ear_flick = false;
        let mut saw_yawn = false;
        let mut saw_idle_15hz = false;
        let mut saw_sleep_4hz = false;

        // Simulate 100 seconds of uninterrupted idle at deterministic 0.1s steps
        for _ in 0..1000 {
            rig_a.tick(0.1, false, PetExpression::Neutral);
            rig_b.tick(0.1, false, PetExpression::Neutral);

            // 100% deterministic zero-wall-clock reproduction across two independent instances
            assert_eq!(
                rig_a.pose(PetExpression::Neutral),
                rig_b.pose(PetExpression::Neutral)
            );

            match rig_a.active_fidget() {
                Some(IdleFidgetKind::SlowBlink) => saw_slow_blink = true,
                Some(IdleFidgetKind::HeadTilt) => saw_head_tilt = true,
                Some(IdleFidgetKind::EarFlick) => saw_ear_flick = true,
                Some(IdleFidgetKind::Yawn) => {
                    saw_yawn = true;
                    assert!(rig_a.pose(PetExpression::Neutral).yawn_amount >= 0.0);
                }
                None => {}
            }
            match rig_a.pacing_tier() {
                FpsPacingTier::Idle => saw_idle_15hz = true,
                FpsPacingTier::Sleep => saw_sleep_4hz = true,
                _ => {}
            }
        }

        assert!(
            saw_slow_blink,
            "expected SlowBlink idle fidget before sleep"
        );
        assert!(saw_head_tilt, "expected HeadTilt idle fidget before sleep");
        assert!(saw_ear_flick, "expected EarFlick idle fidget before sleep");
        assert!(saw_yawn, "expected Yawn idle fidget before sleep");
        assert!(saw_idle_15hz, "expected Idle (15Hz) pacing tier");
        assert!(saw_sleep_4hz, "expected Sleep (4Hz) pacing tier");

        // After 100s uninterrupted idle, cat is in deep-sleep loaf at DeepSleepStatic (0Hz)
        let deep_sleep = rig_a.pose(PetExpression::Neutral);
        assert!(
            deep_sleep.sleep_amount > 0.98,
            "expected deep-sleep loaf, got {}",
            deep_sleep.sleep_amount
        );
        assert!(deep_sleep.eyelid_closure > 0.95);
        assert_eq!(rig_a.pacing_tier(), FpsPacingTier::DeepSleepStatic);
        assert_eq!(rig_a.pacing_tier().frame_interval(), None);

        // A single keystroke immediately wakes the cat back to Active (30Hz)!
        rig_a.on_key_down(PawSide::Right);
        rig_a.tick(1.0 / 30.0, false, PetExpression::Neutral);
        assert_eq!(rig_a.pacing_tier(), FpsPacingTier::Active);
    }

    #[test]
    fn paused_cat_rig_with_off_center_cursor_settles_to_idle_immediately_after_onset() {
        let mut rig = CatRig::new();
        // Move cursor far off-center before pausing
        rig.set_cursor_target(0.95, 0.15);
        for _ in 0..15 {
            rig.tick(1.0 / 30.0, false, PetExpression::Neutral);
        }
        assert!(rig.pose(PetExpression::Neutral).eye_gaze[0] > 0.5);

        // Pause live input: gaze/turn/lean smoothly return to 0.0 and must settle to Idle (15Hz)
        // right after IDLE_PACING_ONSET_SECS (2.4s) instead of pinning Active (30Hz) for 26s!
        for _ in 0..90 {
            rig.tick(1.0 / 30.0, true, PetExpression::Neutral);
        }
        assert!(
            rig.idle_secs >= IDLE_PACING_ONSET_SECS && rig.idle_secs < 4.0,
            "unexpected idle_secs: {}",
            rig.idle_secs
        );
        let paused_pose = rig.pose(PetExpression::Neutral);
        assert!(paused_pose.eye_gaze[0].abs() < 0.02);
        assert!(paused_pose.eye_gaze[1].abs() < 0.02);
        assert_eq!(
            rig.pacing_tier(),
            FpsPacingTier::Idle,
            "paused cat with off-center cursor must settle to Idle (15Hz), not stay pinned at Active (30Hz)"
        );

        // Explicit PetExpression::Sleepy smoothly curls into sleep loaf even before 26s idle
        let mut sleepy_rig = CatRig::new();
        for _ in 0..40 {
            sleepy_rig.tick(0.1, false, PetExpression::Sleepy);
        }
        assert!(
            sleepy_rig.pose(PetExpression::Sleepy).sleep_amount > 0.95,
            "explicit Sleepy expression should enter sleep loaf, got {}",
            sleepy_rig.pose(PetExpression::Sleepy).sleep_amount
        );
    }

    #[test]
    fn pear_shaped_chubby_mochi_proportions_and_dual_mode_swan_neck_tail_arcs() {
        let rest = CatPose::default();
        let sil = rest.silhouette_slices_in(164.0, CANONICAL_CAT_TOP_Y, CANONICAL_CAT_HEIGHT, 1.0);

        let forehead_w = sil.right_pts[0].0 - sil.left_pts[0].0;
        let eye_line_w = sil.right_pts[1].0 - sil.left_pts[1].0;
        let cheek_w = sil.right_pts[2].0 - sil.left_pts[2].0;
        let neck_w = sil.right_pts[3].0 - sil.left_pts[3].0;
        let thigh_w = sil.right_pts[7].0 - sil.left_pts[7].0;

        // Official 0.75x scaled pear-shaped chubby mochi proportions:
        // cheeks = 90.0, soft full neck = 78.0 (~0.87x cheeks), soft chubby thighs = 109.5 (~1.22x cheeks)
        assert!((forehead_w - 73.5).abs() < 0.5, "got {forehead_w}");
        assert!((eye_line_w - 84.0).abs() < 0.5, "got {eye_line_w}");
        assert!((cheek_w - 90.0).abs() < 0.5, "got {cheek_w}");
        assert!((neck_w - 78.0).abs() < 0.5, "got {neck_w}");
        assert!((thigh_w - 109.5).abs() < 0.5, "got {thigh_w}");

        let thigh_to_cheek = thigh_w / cheek_w;
        let neck_to_cheek = neck_w / cheek_w;
        assert!(
            (1.20..=1.24).contains(&thigh_to_cheek),
            "expected pear-shaped thighs ~1.22x cheeks, got {thigh_to_cheek:.4}"
        );
        assert!(
            (0.85..=0.89).contains(&neck_to_cheek),
            "expected soft full neck ~0.87x cheeks, got {neck_to_cheek:.4}"
        );

        // Flatter soft crown dome at t = 0.105 (y = 64.0 + 0.105 * 162.0 = 81.01)
        assert!(
            (80.5..=81.6).contains(&sil.crown_pt.1),
            "expected flatter soft crown dome at t=0.105 (~81.0), got {}",
            sil.crown_pt.1
        );

        // Smooth monotonic outward expansion from neck (slice 3) down to pear thighs (slice 7)
        for idx in 3..7 {
            let w_cur = sil.right_pts[idx].0 - sil.left_pts[idx].0;
            let w_next = sil.right_pts[idx + 1].0 - sil.left_pts[idx + 1].0;
            assert!(
                w_next > w_cur,
                "expected smooth pear taper from slice {idx} ({w_cur}) to {} ({w_next})",
                idx + 1
            );
        }

        // Dual-mode swan-neck tail-key arc: near-right high swan-neck arch vs far-left hip sweep,
        // retracting smoothly after 0.45s linger!
        let mut rig_near = CatRig::new();
        rig_near.on_tail_key_down(0.88, 0.25);
        for _ in 0..8 {
            rig_near.tick(1.0 / 30.0, false, PetExpression::Neutral);
        }
        let near_pose = rig_near.pose(PetExpression::Neutral);
        assert!(near_pose.tail_key_reach > 0.85);
        assert!(
            near_pose.tail_key_cross_left < 0.15,
            "near-right key must use high swan-neck arch (cross_left ~ 0), got {}",
            near_pose.tail_key_cross_left
        );
        let near_curve = near_pose.tail_bezier_with_target_in(
            164.0,
            CANONICAL_CAT_TOP_Y,
            CANONICAL_CAT_HEIGHT,
            Some((236.0, 240.0)),
        );
        assert!(
            (near_curve[3].0 - 236.0).abs() < 8.0 && (near_curve[3].1 - 240.0).abs() < 12.0,
            "expected tail tip near target keycap (236, 240), got {:?}",
            near_curve[3]
        );
        assert!(
            near_curve[2].1 < near_curve[0].1,
            "near-right swan-neck cp2 ({:?}) should arch above tail root ({:?})",
            near_curve[2],
            near_curve[0]
        );

        let mut rig_far = CatRig::new();
        rig_far.on_tail_key_down(0.08, 0.50);
        for _ in 0..8 {
            rig_far.tick(1.0 / 30.0, false, PetExpression::Neutral);
        }
        let far_pose = rig_far.pose(PetExpression::Neutral);
        assert!(
            far_pose.tail_key_cross_left > 0.80,
            "far-left key must use smooth hip-wrap sweep (cross_left ~ 1), got {}",
            far_pose.tail_key_cross_left
        );
        let far_curve = far_pose.tail_bezier_with_target_in(
            164.0,
            CANONICAL_CAT_TOP_Y,
            CANONICAL_CAT_HEIGHT,
            Some((96.0, 254.0)),
        );
        assert!(
            far_curve[1].1 > far_curve[0].1 + 10.0,
            "far-left cp1 ({:?}) should sweep down around hip below root ({:?})",
            far_curve[1],
            far_curve[0]
        );

        // Retracts after 0.45s linger (still extended at 0.35s, retracted to 0.0 by ~1.0s)
        let mut linger_rig = CatRig::new();
        linger_rig.on_tail_key_down(0.85, 0.30);
        linger_rig.tick(0.35, false, PetExpression::Neutral);
        assert!(
            linger_rig.pose(PetExpression::Neutral).tail_key_reach > 0.80,
            "tail must linger on key during 0.45s hold window"
        );
        for _ in 0..24 {
            linger_rig.tick(1.0 / 30.0, false, PetExpression::Neutral);
        }
        assert_eq!(linger_rig.pose(PetExpression::Neutral).tail_key_reach, 0.0);
    }

    #[test]
    fn scruff_drag_and_release_glide_paws_smoothly_without_snapping() {
        let mut rig = CatRig::new();
        rig.on_drag_start();

        // First 0.08s of drag: unhurried ease-in (no sudden snap!)
        rig.tick(0.08, false, PetExpression::Neutral);
        let early_lift = rig.pose(PetExpression::Neutral);
        assert!(
            early_lift.paws_dangling > 0.01 && early_lift.paws_dangling < 0.25,
            "expected non-snappy drag start paw glide (< 0.25 at 0.08s), got {}",
            early_lift.paws_dangling
        );
        assert!(
            early_lift.scruff_amount < 0.35,
            "expected smooth scruff lift (< 0.35 at 0.08s), got {}",
            early_lift.scruff_amount
        );

        // Mid-glide at 0.20s
        rig.tick(0.12, false, PetExpression::Neutral);
        let mid_lift = rig.pose(PetExpression::Neutral);
        assert!(
            (0.35..=0.88).contains(&mid_lift.paws_dangling),
            "expected mid-glide paws_dangling in 0.35..=0.88 at 0.20s, got {}",
            mid_lift.paws_dangling
        );

        // Full settle by 0.55s
        rig.tick(0.35, false, PetExpression::Neutral);
        let settled_lift = rig.pose(PetExpression::Neutral);
        assert!(
            settled_lift.paws_dangling > 0.96 && settled_lift.scruff_amount > 0.96,
            "expected full dangle settle by 0.55s, got paws_dangling={}, scruff={}",
            settled_lift.paws_dangling,
            settled_lift.scruff_amount
        );

        // Release drag: unhurried ease-out over first 0.08s, mid-glide at 0.20s, full settle by 0.55s
        rig.on_drag_end();
        rig.tick(0.08, false, PetExpression::Neutral);
        let early_drop = rig.pose(PetExpression::Neutral);
        assert!(
            early_drop.paws_dangling > 0.72 && early_drop.paws_dangling < 0.99,
            "expected non-snappy drag release (> 0.72 at 0.08s), got {}",
            early_drop.paws_dangling
        );

        rig.tick(0.12, false, PetExpression::Neutral);
        let mid_drop = rig.pose(PetExpression::Neutral);
        assert!(
            (0.12..=0.65).contains(&mid_drop.paws_dangling),
            "expected mid-return paws_dangling in 0.12..=0.65 at 0.20s, got {}",
            mid_drop.paws_dangling
        );

        rig.tick(0.35, false, PetExpression::Neutral);
        let settled_drop = rig.pose(PetExpression::Neutral);
        assert!(
            settled_drop.paws_dangling < 0.03 && settled_drop.scruff_amount < 0.05,
            "expected smooth return settle by 0.55s, got paws_dangling={}, scruff={}",
            settled_drop.paws_dangling,
            settled_drop.scruff_amount
        );
    }

    #[test]
    fn cat_rig_paw_tap_envelope_executes_raise_press_lift_and_held_release_lift() {
        // 1. Single quick tap: 举手 (raise) -> 按键 (firm press) -> 抬手 (rebound lift) -> ready hover
        let mut rig = CatRig::new();
        rig.on_key_down(PawSide::Right);

        // t = 0.02s: 举手 raise wind-up (p ~ 0.111 < 0.24)
        rig.tick(0.02, false, PetExpression::Neutral);
        let raise_pose = rig.pose(PetExpression::Neutral);
        assert!(
            raise_pose.right_paw_lift > 0.90 && raise_pose.right_paw_contact == 0.0,
            "expected high 举手 wind-up at t=0.02s, got lift={}, contact={}",
            raise_pose.right_paw_lift,
            raise_pose.right_paw_contact
        );

        // t = 0.08s: 按键 firm keycap press (p ~ 0.444 in 0.34..0.62)
        rig.tick(0.06, false, PetExpression::Neutral);
        let press_pose = rig.pose(PetExpression::Neutral);
        assert_eq!(press_pose.right_paw_lift, 0.0);
        assert_eq!(press_pose.right_paw_contact, 1.0);

        // t = 0.17s: 抬手 rebound lift (p ~ 0.944 >= 0.62, key not held)
        rig.tick(0.09, false, PetExpression::Neutral);
        let lift_pose = rig.pose(PetExpression::Neutral);
        assert!(
            lift_pose.right_paw_lift > 0.60 && lift_pose.right_paw_contact == 0.0,
            "expected 抬手 rebound lift at t=0.17s, got lift={}, contact={}",
            lift_pose.right_paw_lift,
            lift_pose.right_paw_contact
        );

        // t = 0.22s: post-strike poised hover (0.68, 0.0) while reach lingers
        rig.tick(0.05, false, PetExpression::Neutral);
        let hover_pose = rig.pose(PetExpression::Neutral);
        assert!((hover_pose.right_paw_lift - 0.68).abs() < 1e-5);
        assert_eq!(hover_pose.right_paw_contact, 0.0);

        // 2. Long-held key stays pressed down on keycap, then smoothly lifts over PAW_RELEASE_LIFT_SECS
        let mut hold_rig = CatRig::new();
        hold_rig.set_key_held(PawSide::Left, true);
        hold_rig.on_key_down(PawSide::Left);
        hold_rig.tick(0.30, false, PetExpression::Neutral);
        let held_pose = hold_rig.pose(PetExpression::Neutral);
        assert_eq!(held_pose.left_paw_lift, 0.0);
        assert!((held_pose.left_paw_contact - 0.80).abs() < 1e-5);

        // Release key after strike timer expired -> triggers 0.08s release lift transition
        hold_rig.set_key_held(PawSide::Left, false);
        assert!((hold_rig.left_paw_release_secs - PAW_RELEASE_LIFT_SECS).abs() < 1e-6);
        assert_eq!(hold_rig.pacing_tier(), FpsPacingTier::Active);

        // Immediately at release t = 0: lift starts continuously from 0.0
        let release_start = hold_rig.pose(PetExpression::Neutral);
        assert!(release_start.left_paw_lift < 0.02);

        // Mid-release (0.04s into 0.08s): smooth intermediate lift
        hold_rig.tick(0.04, false, PetExpression::Neutral);
        let mid_release = hold_rig.pose(PetExpression::Neutral);
        assert!(
            mid_release.left_paw_lift > 0.35 && mid_release.left_paw_lift < 0.65,
            "expected smooth mid-release lift, got {}",
            mid_release.left_paw_lift
        );

        // Completed release (0.08s+): settles at 0.68 ready hover
        hold_rig.tick(0.05, false, PetExpression::Neutral);
        let post_release = hold_rig.pose(PetExpression::Neutral);
        assert!((post_release.left_paw_lift - 0.68).abs() < 1e-5);
        assert_eq!(post_release.left_paw_contact, 0.0);
    }

    #[test]
    fn cat_pose_exposes_monotonic_elapsed_secs_freezes_in_deep_sleep_static_and_verifies_paw_hold_linger(
    ) {
        let mut rig = CatRig::new();
        assert_eq!(rig.pose(PetExpression::Neutral).elapsed_secs, 0.0);

        // 1. Keystroke reach lingers across ~0.55s KEYBOARD_PAW_HOLD_SECS window, then tucks gently to 0.0
        rig.on_key_down(PawSide::Left);
        let mut prev_elapsed = 0.0_f32;
        for _ in 0..15 {
            rig.tick(0.03, false, PetExpression::Neutral);
            let p = rig.pose(PetExpression::Neutral);
            assert!(
                p.elapsed_secs > prev_elapsed,
                "elapsed_secs must advance monotonically while active: {} <= {}",
                p.elapsed_secs,
                prev_elapsed
            );
            prev_elapsed = p.elapsed_secs;
        }
        // At t = 0.45s (< 0.55s hold window), typing paw is still hovering over keyboard
        assert!(
            rig.pose(PetExpression::Neutral).left_paw_reach > 0.85,
            "expected typing paw to linger during ~0.55s hold window, got {}",
            rig.pose(PetExpression::Neutral).left_paw_reach
        );
        // Advance past 0.55s + smooth tuck settle (~0.9s more): paw retracts completely to low resting tuckHome (0.0)
        for _ in 0..32 {
            rig.tick(1.0 / 30.0, false, PetExpression::Neutral);
        }
        assert_eq!(
            rig.pose(PetExpression::Neutral).left_paw_reach,
            0.0,
            "typing paw must retract smoothly to low resting tuck after ~0.55s linger"
        );

        // 2. Mouse activity lingers across ~1.35s MOUSE_PAW_HOLD_SECS window with body lean, then tucks
        rig.on_mouse_move(0.20, 0.60);
        for _ in 0..36 {
            rig.tick(1.0 / 30.0, false, PetExpression::Neutral);
        }
        // At 1.20s (< 1.35s mouse linger), mouse paw & torso lean remain engaged
        let mousing = rig.pose(PetExpression::Neutral);
        assert!(
            mousing.mouse_paw_reach > 0.90 && mousing.spine_lean < -0.50,
            "expected mouse paw reach & body lean during 1.35s linger, got reach={}, lean={}",
            mousing.mouse_paw_reach,
            mousing.spine_lean
        );
        for _ in 0..36 {
            rig.tick(1.0 / 30.0, false, PetExpression::Neutral);
        }
        assert_eq!(
            rig.pose(PetExpression::Neutral).mouse_paw_reach,
            0.0,
            "mouse paw must retract smoothly after 1.35s linger"
        );

        // 3. Advance into DeepSleepStatic (0-Hz): CatPose (including elapsed_secs) freezes identically,
        //    then resumes monotonically the instant new input arrives!
        for _ in 0..900 {
            rig.tick(0.1, false, PetExpression::Neutral);
        }
        let frozen_pose_1 = rig.pose(PetExpression::Neutral);
        assert_eq!(frozen_pose_1.pacing, FpsPacingTier::DeepSleepStatic);
        let frozen_elapsed = frozen_pose_1.elapsed_secs;
        assert!(frozen_elapsed > 75.0);

        rig.tick(0.25, false, PetExpression::Neutral);
        let frozen_pose_2 = rig.pose(PetExpression::Neutral);
        assert_eq!(
            frozen_pose_1, frozen_pose_2,
            "CatPose (including elapsed_secs) must remain 100% frozen in DeepSleepStatic"
        );

        rig.on_key_down(PawSide::Right);
        rig.tick(0.05, false, PetExpression::Neutral);
        let woken_pose = rig.pose(PetExpression::Neutral);
        assert_eq!(woken_pose.pacing, FpsPacingTier::Active);
        assert!(
            (woken_pose.elapsed_secs - (frozen_elapsed + 0.05)).abs() < 1e-4,
            "elapsed_secs must resume monotonically upon waking from DeepSleepStatic"
        );
    }

    #[test]
    fn blep_tongue_triggers_on_petting_relaxed_idle_and_playful_moods_and_suppresses_on_open_mouth()
    {
        let mut rig = CatRig::new();
        assert_eq!(rig.pose(PetExpression::Neutral).blep_amount, 0.0);

        // 1. Head pet & chin scratch trigger playful blep that lingers and smoothly retracts
        rig.trigger_hit_zone(ClickTarget::Head);
        rig.tick(0.20, false, PetExpression::Neutral);
        let pet_pose = rig.pose(PetExpression::Neutral);
        assert!(
            pet_pose.blep_amount > 0.80,
            "expected cute blep during head petting, got {}",
            pet_pose.blep_amount
        );

        // Startled tail yowl immediately retracts blep strictly to 0.0 (never overlaps open mouth!)
        rig.trigger_hit_zone(ClickTarget::Tail);
        rig.tick(0.05, false, PetExpression::Neutral);
        let yowl_pose = rig.pose(PetExpression::Neutral);
        assert!(yowl_pose.tail_yowl_amount > 0.6);
        assert_eq!(
            yowl_pose.blep_amount, 0.0,
            "blep_amount must be strictly 0.0 during open tail-yowl mouth"
        );

        // Chin scratch triggers blep, then decays deterministically back to 0.0 after ~1.85s
        rig.tail_yowl_timer_secs = 0.0;
        rig.trigger_hit_zone(ClickTarget::Chin);
        rig.tick(0.25, false, PetExpression::Neutral);
        assert!(rig.pose(PetExpression::Neutral).blep_amount > 0.85);
        for _ in 0..20 {
            rig.tick(0.10, false, PetExpression::Neutral);
        }
        assert_eq!(
            rig.pose(PetExpression::Neutral).blep_amount,
            0.0,
            "petting blep must retract cleanly back to 0.0"
        );

        // 2. Playful Wink/Love expressions show blep, whereas Angry/Surprised suppress it to 0.0
        let fresh = CatRig::new();
        assert!(fresh.pose(PetExpression::Wink).blep_amount > 0.80);
        assert!(fresh.pose(PetExpression::Love).blep_amount > 0.50);
        assert_eq!(fresh.pose(PetExpression::Angry).blep_amount, 0.0);
        assert_eq!(fresh.pose(PetExpression::Surprised).blep_amount, 0.0);

        // 3. Relaxed idle fidgets (SlowBlink / HeadTilt) show natural blep, while Yawn keeps blep == 0.0
        let mut idle_rig = CatRig::new();
        let mut saw_idle_blep = false;
        let mut saw_yawn_suppressed = false;
        for _ in 0..300 {
            idle_rig.tick(0.1, false, PetExpression::Neutral);
            let p = idle_rig.pose(PetExpression::Neutral);
            if p.yawn_amount > 0.05 {
                saw_yawn_suppressed = true;
                assert_eq!(
                    p.blep_amount, 0.0,
                    "blep_amount must never overlap open yawn mouth"
                );
            } else if p.blep_amount > 0.50 {
                saw_idle_blep = true;
            }
        }
        assert!(saw_idle_blep, "expected natural blep during relaxed idle");
        assert!(
            saw_yawn_suppressed,
            "expected yawn fidget to be exercised and keep blep suppressed"
        );
    }
}
