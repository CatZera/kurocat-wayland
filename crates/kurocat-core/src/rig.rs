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

/// Activity linger (seconds) before smoothly tucking a typing paw back to the chest (~0.55s settle).
pub const KEYBOARD_PAW_HOLD_SECS: f32 = 0.34;

/// Activity linger (seconds) before smoothly tucking the mouse paw back to the chest (~0.75s settle).
pub const MOUSE_PAW_HOLD_SECS: f32 = 0.52;

/// Duration of shake-to-dizzy spiral eyes in seconds.
pub const DIZZY_DURATION_SECS: f32 = 3.8;

/// Official KuroCat 11-slice continuous mochi silhouette half-width profile (`(t, half_width)`),
/// tuned with plush chibi head proportions (`t = 0.12..=0.38`) inside canonical `315 x 330` design space.
pub const BODY_SLICES: [(f32, f32); 11] = [
    (0.12, 45.00), // fuller chibi forehead / ear base
    (0.21, 52.00), // expressive eye line
    (0.30, 55.50), // chubby cheeks widest
    (0.38, 45.00), // gentle neck indent, zero seam
    (0.47, 45.55), // upper chest
    (0.57, 46.80), // mid chest
    (0.68, 50.60), // plump belly (subtly trimmed for chibi big-head pop)
    (0.79, 52.75), // widest soft thighs
    (0.90, 49.80), // lower thigh curve
    (0.97, 42.00), // tapers softly inward at base
    (1.00, 33.25), // cozy bottom rest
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
    pub expression: PetExpression,
    pub left_paw_strike: f32,
    pub right_paw_strike: f32,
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
    pub pacing: FpsPacingTier,
}

impl Default for CatPose {
    fn default() -> Self {
        Self {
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
            expression: PetExpression::Neutral,
            left_paw_strike: 0.0,
            right_paw_strike: 0.0,
            left_paw_reach: 0.0,
            right_paw_reach: 0.0,
            mouse_paw_reach: 0.0,
            mouse_click_impulse: 0.0,
            paws_dangling: 0.0,
            tail_sway: 0.0,
            tail_recoil: 0.0,
            tail_flick: 0.0,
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
        let lean_x = (self.spine_lean * 16.0 + self.typing_sway * 8.5) * shear + scruff_swing_x;

        let sway_dip_y = self.typing_sway.abs() * 2.0 * shear;
        let sleep_sink_y = self.sleep_amount * 9.2 * shear;
        let squash_dip_y = self.squash * 3.2 * shear;
        let yawn_lift_y = -(self.yawn_amount * 3.6 + self.tail_yowl_amount * 2.2) * shear;
        let chin_lift_y = -self.chin_lift * 4.0 * shear;
        // Zero at t = 1.0 when scruff_clamped == 0.0; lifts scruff & elongates dangling torso during drag!
        let scruff_lift_y = scruff_clamped * (-7.5 + (tc - 0.18) * 8.5);
        let lean_drop_y = self.spine_lean.abs() * 2.8 * shear;
        let hunch_y = (self.hunch * 6.0 + self.breath_wave * 1.0) * shear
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

        let crown_rel_y = self.spine_point_in(0.090, center_x, top_y, height).1 - head_center.1;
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

fn step_paw_reach_spring(spring: &mut Spring1D, active: bool, is_dragging: bool, dt: f32) {
    if active {
        spring.hz = 5.4;
        spring.damping = 0.88;
        spring.step(1.0, dt);
    } else if is_dragging {
        spring.hz = 2.0;
        spring.damping = 0.90;
        spring.step(0.0, dt);
    } else {
        spring.hz = 2.8;
        spring.damping = 0.92;
        spring.step(0.0, dt);
    }
    if !active && spring.is_settled(0.0, 0.003, 0.02) {
        spring.set(0.0);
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

    // Typing / mouse activity, smooth paw reach & ear twitches
    pub typing_energy: f32,
    pub typing_sway: f32,
    pub left_paw_timer_secs: f32,
    pub right_paw_timer_secs: f32,
    pub mouse_click_timer_secs: f32,
    #[serde(default = "default_paw_reach_spring")]
    pub left_paw_reach: Spring1D,
    #[serde(default = "default_paw_reach_spring")]
    pub right_paw_reach: Spring1D,
    #[serde(default = "default_paw_reach_spring")]
    pub mouse_paw_reach: Spring1D,
    #[serde(default)]
    pub left_paw_hold_secs: f32,
    #[serde(default)]
    pub right_paw_hold_secs: f32,
    #[serde(default)]
    pub mouse_paw_hold_secs: f32,
    #[serde(default)]
    left_key_held: bool,
    #[serde(default)]
    right_key_held: bool,
    #[serde(default)]
    mouse_button_held: bool,
    pub ear_twitch_left: f32,
    pub ear_twitch_right: f32,

    // 5 hit-zone micro-reaction timers
    pub boop_timer_secs: f32,
    pub chin_timer_secs: f32,
    pub tail_yowl_timer_secs: f32,
    pub head_pet_timer_secs: f32,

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
            left_paw_timer_secs: 0.0,
            right_paw_timer_secs: 0.0,
            mouse_click_timer_secs: 0.0,
            left_paw_reach: default_paw_reach_spring(),
            right_paw_reach: default_paw_reach_spring(),
            mouse_paw_reach: default_paw_reach_spring(),
            left_paw_hold_secs: 0.0,
            right_paw_hold_secs: 0.0,
            mouse_paw_hold_secs: 0.0,
            left_key_held: false,
            right_key_held: false,
            mouse_button_held: false,
            ear_twitch_left: 0.0,
            ear_twitch_right: 0.0,

            boop_timer_secs: 0.0,
            chin_timer_secs: 0.0,
            tail_yowl_timer_secs: 0.0,
            head_pet_timer_secs: 0.0,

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
            paused: false,

            pupil_dilation: 1.0,

            fidget: None,
            next_fidget_idle_secs: 4.2,
            fidget_cycle_idx: 0,
            sleep_amount: 0.0,
            rng_state: 0x9E37_79B9,
        }
    }

    fn next_rand_bit(&mut self) -> bool {
        let mut x = self.rng_state;
        if x == 0 {
            x = 0x9E37_79B9;
        }
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng_state = x;
        (x & 1) != 0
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
            && self.scruff.is_settled(0.0, 0.02, 0.08)
            && self.scruff_swing.is_settled(0.0, 0.03, 0.10)
            && self.tail_recoil.is_settled(0.0, 0.02, 0.10)
            && self.left_paw_reach.is_settled(0.0, 0.015, 0.08)
            && self.right_paw_reach.is_settled(0.0, 0.015, 0.08)
            && self.mouse_paw_reach.is_settled(0.0, 0.015, 0.08)
    }

    /// Synchronize `paused` flag so resting spring targets immediately reflect pause/unpause.
    #[inline]
    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
        if paused {
            self.left_key_held = false;
            self.right_key_held = false;
            self.mouse_button_held = false;
            self.left_paw_hold_secs = 0.0;
            self.right_paw_hold_secs = 0.0;
            self.mouse_paw_hold_secs = 0.0;
        }
    }

    /// Update whether at least one key assigned to `paw` is currently held down.
    #[inline]
    pub fn set_key_held(&mut self, paw: PawSide, held: bool) {
        match paw {
            PawSide::Left => {
                self.left_key_held = held;
                if held && !self.paused && !self.is_dragging {
                    self.wake_from_idle();
                    self.left_paw_hold_secs = KEYBOARD_PAW_HOLD_SECS;
                }
            }
            PawSide::Right => {
                self.right_key_held = held;
                if held && !self.paused && !self.is_dragging {
                    self.wake_from_idle();
                    self.right_paw_hold_secs = KEYBOARD_PAW_HOLD_SECS;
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

    fn desired_resting_targets(&self) -> (f32, f32, f32, f32) {
        if self.paused {
            return (0.0, 0.0, 0.0, 0.0);
        }
        let awake = 1.0 - self.sleep_amount;
        let gx = ((self.cursor_target[0] - 0.5) * 2.0).clamp(-1.0, 1.0) * awake;
        let gy = ((self.cursor_target[1] - 0.5) * 2.0).clamp(-1.0, 1.0) * awake;
        let face_x = (gx * 0.72).clamp(-1.0, 1.0);
        let lean = (gx * 0.36).clamp(-1.0, 1.0);
        (gx, gy, face_x, lean)
    }

    /// Current multi-tier FPS pacing hint (`Active` 30 Hz -> `Idle` 15 Hz -> `Sleep` 4 Hz -> `DeepSleepStatic`).
    pub fn pacing_tier(&self) -> FpsPacingTier {
        let has_transient = self.is_dragging
            || self.left_paw_timer_secs > 0.0
            || self.right_paw_timer_secs > 0.0
            || self.mouse_click_timer_secs > 0.0
            || self.left_paw_hold_secs > 0.0
            || self.right_paw_hold_secs > 0.0
            || self.mouse_paw_hold_secs > 0.0
            || self.left_key_held
            || self.right_key_held
            || self.mouse_button_held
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

    /// Record a keystroke strike on `paw`, driving squash-and-stretch, typing hunch, sway, and ear twitch.
    pub fn on_key_down(&mut self, paw: PawSide) {
        self.wake_from_idle();
        let side_sign = match paw {
            PawSide::Left => {
                self.left_paw_timer_secs = PAW_STRIKE_DURATION_SECS;
                if !self.is_dragging {
                    self.left_paw_hold_secs = KEYBOARD_PAW_HOLD_SECS;
                    self.left_paw_reach.x = self.left_paw_reach.x.max(0.42);
                    self.left_paw_reach.v = self.left_paw_reach.v.max(10.0);
                    if !self.mouse_button_held {
                        self.mouse_paw_hold_secs = 0.0;
                    }
                }
                -1.0
            }
            PawSide::Right => {
                self.right_paw_timer_secs = PAW_STRIKE_DURATION_SECS;
                if !self.is_dragging {
                    self.right_paw_hold_secs = KEYBOARD_PAW_HOLD_SECS;
                    self.right_paw_reach.x = self.right_paw_reach.x.max(0.42);
                    self.right_paw_reach.v = self.right_paw_reach.v.max(10.0);
                }
                1.0
            }
        };
        self.typing_energy = (self.typing_energy + 0.32).min(1.0);
        self.typing_sway = (self.typing_sway * 0.35 + side_sign * 0.45).clamp(-1.0, 1.0);
        self.squash.kick(3.4);
        self.hunch.kick(1.7);
        self.head_tilt.kick(side_sign * 0.62);
        if paw == PawSide::Left {
            self.ear_twitch_left = 1.0;
        } else {
            self.ear_twitch_right = 1.0;
        }
    }

    /// Record a global mouse/trackpad button click, driving tactile body squash and paw press.
    pub fn on_mouse_click(&mut self) {
        self.wake_from_idle();
        self.mouse_click_timer_secs = MOUSE_CLICK_PULSE_SECS;
        if !self.is_dragging {
            self.mouse_paw_hold_secs = MOUSE_PAW_HOLD_SECS;
            self.mouse_paw_reach.x = self.mouse_paw_reach.x.max(0.46);
            self.mouse_paw_reach.v = self.mouse_paw_reach.v.max(10.0);
            if !self.left_key_held {
                self.left_paw_hold_secs = 0.0;
            }
        }
        self.squash.kick(2.4);
        self.ear_perk.kick(1.9);
        if self.next_rand_bit() {
            self.ear_twitch_left = 0.85;
        } else {
            self.ear_twitch_right = 0.85;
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
                // Chin scratch: blissful chin lift, happy eyes, floating hearts!
                self.chin_timer_secs = 1.15;
                self.head_tilt.kick(-0.78);
                self.ear_perk.kick(2.2);
                self.squash.kick(-1.25);
            }
            ClickTarget::Tail => {
                // Tail poke yowl: startled tail whip recoil, airplane ears, open yowl mouth!
                self.tail_yowl_timer_secs = CLICK_REACTION_DURATION_SECS;
                let dir = if self.next_rand_bit() { 1.0 } else { -1.0 };
                self.tail_recoil.kick(dir * 23.5);
                self.ear_perk.kick(-5.2);
                self.squash.kick(-3.0);
            }
            ClickTarget::Head => {
                // Head pet: happy squint, cozy head lean, warm purr bounce!
                self.head_pet_timer_secs = 1.05;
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
        self.left_paw_hold_secs = 0.0;
        self.right_paw_hold_secs = 0.0;
        self.mouse_paw_hold_secs = 0.0;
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

        self.elapsed_secs += dt;
        if !self.is_dragging {
            self.idle_secs += dt;
        }

        // Decay short impulse timers
        decay_timer(&mut self.left_paw_timer_secs, dt);
        decay_timer(&mut self.right_paw_timer_secs, dt);
        decay_timer(&mut self.mouse_click_timer_secs, dt);
        decay_timer(&mut self.boop_timer_secs, dt);
        decay_timer(&mut self.chin_timer_secs, dt);
        decay_timer(&mut self.tail_yowl_timer_secs, dt);
        decay_timer(&mut self.head_pet_timer_secs, dt);
        decay_timer(&mut self.dizzy_timer_secs, dt);

        if paused || self.is_dragging {
            self.left_paw_hold_secs = 0.0;
            self.right_paw_hold_secs = 0.0;
            self.mouse_paw_hold_secs = 0.0;
        } else {
            if self.left_key_held || self.right_key_held || self.mouse_button_held {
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
        }

        let want_left_reach =
            !paused && !self.is_dragging && (self.left_key_held || self.left_paw_hold_secs > 0.0);
        let want_right_reach =
            !paused && !self.is_dragging && (self.right_key_held || self.right_paw_hold_secs > 0.0);
        let want_mouse_reach = !paused
            && !self.is_dragging
            && (self.mouse_button_held || self.mouse_paw_hold_secs > 0.0);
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

        self.typing_energy *= (-3.2 * dt).exp();
        if self.typing_energy < 0.005 {
            self.typing_energy = 0.0;
        }
        self.typing_sway *= (-5.5 * dt).exp();
        if self.typing_sway.abs() < 0.004 {
            self.typing_sway = 0.0;
        }
        self.ear_twitch_left = (self.ear_twitch_left - dt * 5.2).max(0.0);
        self.ear_twitch_right = (self.ear_twitch_right - dt * 5.2).max(0.0);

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

        let raw_gx = if paused {
            0.0
        } else {
            ((self.cursor_target[0] - 0.5) * 2.0).clamp(-1.0, 1.0)
        };
        let raw_gy = if paused {
            0.0
        } else {
            ((self.cursor_target[1] - 0.5) * 2.0).clamp(-1.0, 1.0)
        };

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

        self.eye_x.step(raw_gx * calm, dt);
        self.eye_y.step(raw_gy * calm, dt);
        self.face_turn.step(raw_gx * 0.72 * calm, dt);
        self.spine_lean.step(raw_gx * 0.36 * calm, dt);

        let hunch_target = (self.typing_energy * 0.72 + scruff_clamped * 0.24) * awake;
        self.last_hunch_target = hunch_target;
        self.hunch.step(hunch_target, dt);
        self.squash.step(0.0, dt);
        self.tail_recoil.step(0.0, dt);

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
        let desired_tilt = raw_gx * 0.056 * calm + fidget_tilt + scruff_tilt + dizzy_sway;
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
        let mut l_flick = 0.0_f32;
        let mut r_flick = 0.0_f32;
        let mut tail_flick = 0.0_f32;
        if let Some(f) = self.fidget {
            let u = f.progress();
            match f.kind {
                IdleFidgetKind::SlowBlink => {
                    slow_blink_close = 0.96 * (u * PI).sin();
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
        let mouse_click_impulse =
            (self.mouse_click_timer_secs / MOUSE_CLICK_PULSE_SECS).clamp(0.0, 1.0);

        let tail_sway = if freeze_cycles {
            0.0
        } else {
            tail_sway_from_phase(self.tail_sway_phase)
        };

        CatPose {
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
            expression: base_expression,
            left_paw_strike,
            right_paw_strike,
            left_paw_reach: self.left_paw_reach.x.clamp(0.0, 1.0),
            right_paw_reach: self.right_paw_reach.x.clamp(0.0, 1.0),
            mouse_paw_reach: self.mouse_paw_reach.x.clamp(0.0, 1.0),
            mouse_click_impulse,
            paws_dangling: scruff_clamped * scruff_clamped * (3.0 - 2.0 * scruff_clamped),
            tail_sway,
            tail_recoil: self.tail_recoil.x.clamp(-2.2, 2.2),
            tail_flick,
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

        // Keystroke kicks typing squash, hunch, paw strike, and subtle ear twitch
        rig.on_key_down(PawSide::Left);
        rig.tick(0.04, false, PetExpression::Neutral);
        let typed = rig.pose(PetExpression::Neutral);
        assert!(
            typed.squash > 0.05,
            "expected positive typing squash, got {}",
            typed.squash
        );
        assert!(
            typed.hunch > 0.02,
            "expected forward typing hunch, got {}",
            typed.hunch
        );
        assert!(typed.left_paw_strike > 0.5);
        assert!(
            typed.ear_twitch_left > 0.0 || typed.ear_twitch_right > 0.0,
            "expected subtle ear twitch on keystroke"
        );

        // Global mouse click drives mouse_click_impulse and squash bounce
        rig.on_mouse_click();
        rig.tick(0.03, false, PetExpression::Neutral);
        let clicked = rig.pose(PetExpression::Neutral);
        assert!(clicked.mouse_click_impulse > 0.5);

        // Moving cursor to top-right drives 2.5D head-turn parallax, gaze, and spine lean
        rig.set_cursor_target(0.95, 0.15);
        for _ in 0..18 {
            rig.tick(1.0 / 30.0, false, PetExpression::Neutral);
        }
        let tracked = rig.pose(PetExpression::Neutral);
        assert!(
            tracked.eye_gaze[0] > 0.4,
            "expected rightward gaze, got {:?}",
            tracked.eye_gaze
        );
        assert!(
            tracked.eye_gaze[1] < -0.3,
            "expected upward gaze, got {:?}",
            tracked.eye_gaze
        );
        assert!(
            tracked.face_turn_x > 0.25,
            "expected 2.5D rightward face turn, got {}",
            tracked.face_turn_x
        );
        assert!(
            tracked.spine_lean > 0.10,
            "expected spine lean toward cursor, got {}",
            tracked.spine_lean
        );

        // Spine deforms smoothly from base (fixed at center_x) up to head
        let base = tracked.spine_point_in(1.0, 164.0, CANONICAL_CAT_TOP_Y, CANONICAL_CAT_HEIGHT);
        let head = tracked.spine_point_in(0.24, 164.0, CANONICAL_CAT_TOP_Y, CANONICAL_CAT_HEIGHT);
        assert!(
            (base.0 - 164.0).abs() < 1e-3,
            "seated base must stay grounded at 164.0"
        );
        assert!(
            head.0
                > rest
                    .spine_point_in(0.24, 164.0, CANONICAL_CAT_TOP_Y, CANONICAL_CAT_HEIGHT)
                    .0
                    + 3.0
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
    fn chibi_head_proportions_and_gentler_motion_amplitudes_stay_plush_and_bounded() {
        let rest = CatPose::default();
        let sil = rest.silhouette_slices_in(164.0, CANONICAL_CAT_TOP_Y, CANONICAL_CAT_HEIGHT, 1.0);

        let forehead_w = sil.right_pts[0].0 - sil.left_pts[0].0;
        let eye_line_w = sil.right_pts[1].0 - sil.left_pts[1].0;
        let cheek_w = sil.right_pts[2].0 - sil.left_pts[2].0;
        let neck_w = sil.right_pts[3].0 - sil.left_pts[3].0;
        let thigh_w = sil.right_pts[7].0 - sil.left_pts[7].0;

        assert!(
            (88.0..=93.0).contains(&forehead_w),
            "expected fuller chibi forehead width in 88..=93, got {forehead_w}"
        );
        assert!(
            (101.0..=107.0).contains(&eye_line_w),
            "expected chibi eye-line width in 101..=107, got {eye_line_w}"
        );
        assert!(
            (108.0..=114.0).contains(&cheek_w),
            "expected plush chibi cheek width in 108..=114, got {cheek_w}"
        );
        assert!(
            (103.0..=108.0).contains(&thigh_w),
            "expected subtly trimmed lower-body thigh width in 103..=108, got {thigh_w}"
        );
        assert!(
            cheek_w >= thigh_w * 1.03,
            "expected big-head chibi cheeks ({cheek_w}) >= 103% of thigh width ({thigh_w})"
        );
        assert!(
            (cheek_w - neck_w) >= 18.0,
            "expected clear round cheek-to-neck chibi contour indent (>= 18px total), got {}",
            cheek_w - neck_w
        );
        // Smooth monotonic chest-to-thigh curve without double neck pinch
        for idx in 3..7 {
            let w_cur = sil.right_pts[idx].0 - sil.left_pts[idx].0;
            let w_next = sil.right_pts[idx + 1].0 - sil.left_pts[idx + 1].0;
            assert!(
                w_next > w_cur,
                "expected smooth outward taper from slice {idx} ({w_cur}) to {} ({w_next})",
                idx + 1
            );
        }

        // Full rightward gaze lean stays visible yet gentle (3.5..=6.2 px at head center)
        let mut rig = CatRig::new();
        rig.set_cursor_target(1.0, 0.5);
        for _ in 0..30 {
            rig.tick(1.0 / 30.0, false, PetExpression::Neutral);
        }
        let leaned = rig.pose(PetExpression::Neutral);
        let head_rest = rest.spine_point_in(0.24, 164.0, CANONICAL_CAT_TOP_Y, CANONICAL_CAT_HEIGHT);
        let head_lean =
            leaned.spine_point_in(0.24, 164.0, CANONICAL_CAT_TOP_Y, CANONICAL_CAT_HEIGHT);
        let lean_dx = head_lean.0 - head_rest.0;
        assert!(
            (3.5..=6.2).contains(&lean_dx),
            "expected gentle refined head lean in 3.5..=6.2 px, got {lean_dx}"
        );

        // Single keystroke sway + squash stays cozy and non-exaggerated
        let mut type_rig = CatRig::new();
        type_rig.on_key_down(PawSide::Left);
        type_rig.tick(0.04, false, PetExpression::Neutral);
        let typed = type_rig.pose(PetExpression::Neutral);
        let head_typed =
            typed.spine_point_in(0.24, 164.0, CANONICAL_CAT_TOP_Y, CANONICAL_CAT_HEIGHT);
        assert!(
            (head_typed.0 - head_rest.0).abs() <= 5.2,
            "expected refined typing head sway <= 5.2 px, got {}",
            (head_typed.0 - head_rest.0).abs()
        );
        let typed_sil =
            typed.silhouette_slices_in(164.0, CANONICAL_CAT_TOP_Y, CANONICAL_CAT_HEIGHT, 1.0);
        let typed_thigh_w = typed_sil.right_pts[7].0 - typed_sil.left_pts[7].0;
        assert!(
            typed_thigh_w > thigh_w && typed_thigh_w <= thigh_w * 1.022,
            "expected subtle mochi squash swell (<= 2.2%), rest={thigh_w}, typed={typed_thigh_w}"
        );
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
}
