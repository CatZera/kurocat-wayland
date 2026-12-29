//! Pure math and Wayland protocol policy helpers for `Overlay Surface` layout,
//! layer Z-order, edge-peek margin clamping, `(0, 0)` origin recovery,
//! `wp_fractional_scale_v1` buffer sizing, and `Grab Coordinate Mode` auto-probing.

use std::time::{Duration, Instant};

use kurocat_core::{normalize_scale, GrabCoordinateMode, GuestDockMode, OverlayMode};
use kurocat_render::LogicalRect;
use smithay_client_toolkit::shell::wlr_layer::Layer;

/// `zwlr_layer_surface_v1` namespace for the host pet `Overlay Surface`.
pub const MAIN_SURFACE_NAMESPACE: &str = "kurocat-pet";

/// `zwlr_layer_surface_v1` namespace for a visiting friend's `Overlay Surface`.
pub const VISIT_GUEST_SURFACE_NAMESPACE: &str = "kurocat-visit-guest";

/// Denominator used by `wp_fractional_scale_v1::preferred_scale` (`scale * 120`).
pub const FRACTIONAL_SCALE_DENOMINATOR: u32 = 120;

/// Minimum pointer movement (in logical pixels) before a button-1 press becomes a drag.
pub const DRAG_THRESHOLD_LOGICAL_PX: f64 = 6.0;

/// Minimum fraction of surface width/height kept inside output bounds during edge-peek clamping.
pub const MIN_EDGE_PEEK_RATIO: f64 = 0.20;

/// Minimum logical pixels of surface width/height kept inside output bounds during edge-peek clamping.
pub const MIN_EDGE_PEEK_LOGICAL_PX: f64 = 40.0;

/// Default horizontal gap between `Main` and `VisitGuest` in `GuestDockMode::Beside`.
pub const BESIDE_DOCK_GAP_LOGICAL_PX: i32 = 12;

/// Default screen-edge padding in `GuestDockMode::EdgeLeft` / `GuestDockMode::EdgeRight`.
pub const EDGE_DOCK_PADDING_LOGICAL_PX: i32 = 12;

/// Brief grace window keeping an active wlroots `LiveSurfaceOrigin` / `Unprobed` layer drag armed
/// across transient `wl_pointer.leave` events during rapid cursor motion before the compositor
/// applies the expanded drag input region or updated layer margins.
pub const DRAG_LEAVE_GRACE_DURATION: Duration = Duration::from_millis(250);

/// Policy outcome when `wl_pointer.leave` arrives on a surface with an active button-1 drag session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragLeaveDecision {
    /// Keep the drag session armed until `deadline`, resuming seamlessly if `Enter` / `Motion`
    /// arrives before expiry and finalizing cleanly if the pointer remains outside past `deadline`.
    HoldInGrace { deadline: Instant },
    /// Immediately finish or cancel the drag session.
    EndImmediately,
}

/// Clamp an optional `calloop` poll timeout against an optional pending drag-leave grace remaining duration.
#[inline]
pub fn clamp_poll_timeout_for_drag_grace(
    poll_timeout: Option<Duration>,
    grace_remaining: Option<Duration>,
) -> Option<Duration> {
    match (poll_timeout, grace_remaining) {
        (Some(poll), Some(rem)) => Some(poll.min(rem)),
        (None, Some(rem)) => Some(rem),
        (other, None) => other,
    }
}

/// Logical identifier for each managed Wayland pet surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SurfaceId {
    /// Primary host desktop pet (`"kurocat-pet"`).
    Main,
    /// Visiting friend's guest cat (`"kurocat-visit-guest"`).
    VisitGuest,
}

impl SurfaceId {
    /// Official `zwlr_layer_surface_v1` namespace for this surface.
    #[inline]
    pub const fn namespace(self) -> &'static str {
        match self {
            Self::Main => MAIN_SURFACE_NAMESPACE,
            Self::VisitGuest => VISIT_GUEST_SURFACE_NAMESPACE,
        }
    }

    /// `xdg_toplevel` `app_id` used in `Graceful Fallback` mode.
    #[inline]
    pub const fn app_id(self) -> &'static str {
        match self {
            Self::Main => "org.kurocat.wayland",
            Self::VisitGuest => "org.kurocat.wayland.guest",
        }
    }

    /// Human-readable `xdg_toplevel` window title used in `Graceful Fallback` mode.
    #[inline]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Main => "KuroCat",
            Self::VisitGuest => "KuroCat Guest",
        }
    }
}

/// Wayland `zwlr_layer_shell_v1` Z-depth layer policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SurfaceLayer {
    Background,
    Bottom,
    Top,
    Overlay,
}

impl From<SurfaceLayer> for Layer {
    #[inline]
    fn from(layer: SurfaceLayer) -> Self {
        match layer {
            SurfaceLayer::Background => Layer::Background,
            SurfaceLayer::Bottom => Layer::Bottom,
            SurfaceLayer::Top => Layer::Top,
            SurfaceLayer::Overlay => Layer::Overlay,
        }
    }
}

impl From<Layer> for SurfaceLayer {
    #[inline]
    fn from(layer: Layer) -> Self {
        match layer {
            Layer::Background => Self::Background,
            Layer::Bottom => Self::Bottom,
            Layer::Top => Self::Top,
            Layer::Overlay => Self::Overlay,
            _ => Self::Top,
        }
    }
}

/// Compute the target `SurfaceLayer` for a standalone pet `Overlay Surface`.
///
/// - `!always_on_top` -> `SurfaceLayer::Bottom` (above wallpaper, below normal windows).
/// - `always_on_top && yield_on_fullscreen` -> `SurfaceLayer::Top` (above normal windows, yields to fullscreen).
/// - `always_on_top && !yield_on_fullscreen` -> `SurfaceLayer::Overlay` (above all windows including fullscreen).
#[inline]
pub const fn layer_for_pet(always_on_top: bool, yield_on_fullscreen: bool) -> SurfaceLayer {
    if !always_on_top {
        SurfaceLayer::Bottom
    } else if yield_on_fullscreen {
        SurfaceLayer::Top
    } else {
        SurfaceLayer::Overlay
    }
}

/// Compute `(main_layer, guest_layer)` for dual-cat online Visit presentation.
///
/// - Side-by-side / edge-docked modes (`Beside`, `EdgeLeft`, `EdgeRight`) place both cats on
///   `layer_for_pet(always_on_top, yield_on_fullscreen)` so both behave identically around fullscreen apps.
/// - Stacked / overlapping modes (`Stack`, `StackHostTop`, `CoType`, `Free`) assign deterministic
///   Z-order (`Overlay` above `Top` when `always_on_top && !yield_on_fullscreen`):
///   - `GuestDockMode::Stack`: visiting guest on top (`(Top, Overlay)`).
///   - `GuestDockMode::StackHostTop`: host pet on top (`(Overlay, Top)`).
///   - `GuestDockMode::Free` / `GuestDockMode::CoType`: `main_priority_on_top` selects whether
///     `Main` (`true`) or `VisitGuest` (`false`) occupies the upper layer.
#[inline]
pub const fn layers_for_visit_stack(
    dock_mode: GuestDockMode,
    main_priority_on_top: bool,
    always_on_top: bool,
    yield_on_fullscreen: bool,
) -> (SurfaceLayer, SurfaceLayer) {
    let base = layer_for_pet(always_on_top, yield_on_fullscreen);
    if !matches!(base, SurfaceLayer::Overlay) {
        return (base, base);
    }

    let main_on_top = match dock_mode {
        GuestDockMode::Beside | GuestDockMode::EdgeLeft | GuestDockMode::EdgeRight => {
            return (base, base);
        }
        GuestDockMode::Stack => false,
        GuestDockMode::StackHostTop => true,
        GuestDockMode::Free | GuestDockMode::CoType => main_priority_on_top,
    };

    if main_on_top {
        (SurfaceLayer::Overlay, SurfaceLayer::Top)
    } else {
        (SurfaceLayer::Top, SurfaceLayer::Overlay)
    }
}

/// Clamp `Anchor::TOP | Anchor::LEFT` layer margins `(x, y)` so at least `max(20%, 40px)`
/// (clamped to window and output size) of the pet remains grabbable inside `[0, mon_w] x [0, mon_h]`.
pub fn clamp_layer_margins(
    x: f64,
    y: f64,
    win_w: f64,
    win_h: f64,
    mon_w: f64,
    mon_h: f64,
) -> (i32, i32) {
    let cx = clamp_single_axis_margin(x, win_w, mon_w);
    let cy = clamp_single_axis_margin(y, win_h, mon_h);
    (cx, cy)
}

#[inline]
fn clamp_single_axis_margin(pos: f64, win_len: f64, mon_len: f64) -> i32 {
    let safe_pos = if pos.is_finite() { pos } else { 0.0 };
    if !mon_len.is_finite() || mon_len <= 0.0 {
        return safe_pos
            .clamp(f64::from(i32::MIN / 2), f64::from(i32::MAX / 2))
            .round() as i32;
    }

    let w = if win_len.is_finite() && win_len > 0.0 {
        win_len
    } else {
        1.0
    };
    let keep = (w * MIN_EDGE_PEEK_RATIO)
        .max(MIN_EDGE_PEEK_LOGICAL_PX)
        .min(w)
        .min(mon_len);

    let min_pos = keep - w;
    let max_pos = (mon_len - keep).max(min_pos);
    safe_pos.clamp(min_pos, max_pos).round() as i32
}

/// Returns `true` when persisted `(x, y)` is the bogus `(0, 0)` Wayland origin sentinel
/// that should be recovered to the bottom-right corner on startup.
#[inline]
pub const fn should_recover_origin(x: i32, y: i32) -> bool {
    x == 0 && y == 0
}

/// Compute default bottom-right logical `(x, y)` margins inside `(mon_w, mon_h)` with `(pad_x, pad_y)`
/// padding, clamped so the surface always remains grabbable inside output bounds.
pub fn default_bottom_right_logical(
    win_w: u32,
    win_h: u32,
    mon_w: u32,
    mon_h: u32,
    pad_x: i32,
    pad_y: i32,
) -> (i32, i32) {
    let raw_x = (i64::from(mon_w) - i64::from(win_w) - i64::from(pad_x)).max(0) as f64;
    let raw_y = (i64::from(mon_h) - i64::from(win_h) - i64::from(pad_y)).max(0) as f64;
    clamp_layer_margins(
        raw_x,
        raw_y,
        f64::from(win_w.max(1)),
        f64::from(win_h.max(1)),
        f64::from(mon_w),
        f64::from(mon_h),
    )
}

/// Compute the logical `(x, y)` margin for a visiting friend's `Overlay Surface` relative to the
/// host pet according to `GuestDockMode` (`None` for `GuestDockMode::Free`).
pub fn guest_dock_position(
    dock_mode: GuestDockMode,
    host_pos: (i32, i32),
    host_size: (u32, u32),
    guest_size: (u32, u32),
    mon_size: Option<(u32, u32)>,
) -> Option<(i32, i32)> {
    let hw = host_size.0.max(1) as i32;
    let hh = host_size.1.max(1) as i32;
    let gw = guest_size.0.max(1) as i32;
    let gh = guest_size.1.max(1) as i32;

    // Align bottom edges when window heights differ.
    let aligned_y = host_pos.1.saturating_add(hh.saturating_sub(gh));

    let (raw_x, raw_y) = match dock_mode {
        GuestDockMode::Free => return None,
        GuestDockMode::Beside => {
            let left_x = host_pos
                .0
                .saturating_sub(gw)
                .saturating_sub(BESIDE_DOCK_GAP_LOGICAL_PX);
            let right_x = host_pos
                .0
                .saturating_add(hw)
                .saturating_add(BESIDE_DOCK_GAP_LOGICAL_PX);
            let x = if left_x >= 0 { left_x } else { right_x };
            (x, aligned_y)
        }
        GuestDockMode::CoType => {
            let step = (gw * 3) / 4;
            let left_x = host_pos.0.saturating_sub(step);
            let right_x = host_pos.0.saturating_add((hw * 3) / 4);
            let x = if left_x >= 0 { left_x } else { right_x };
            (x, aligned_y)
        }
        GuestDockMode::Stack => (host_pos.0.saturating_sub(20), aligned_y.saturating_sub(26)),
        GuestDockMode::StackHostTop => {
            (host_pos.0.saturating_add(20), aligned_y.saturating_sub(26))
        }
        GuestDockMode::EdgeLeft => (EDGE_DOCK_PADDING_LOGICAL_PX, aligned_y),
        GuestDockMode::EdgeRight => {
            let right_edge = mon_size
                .map(|(mw, _)| {
                    (mw as i32)
                        .saturating_sub(gw)
                        .saturating_sub(EDGE_DOCK_PADDING_LOGICAL_PX)
                })
                .unwrap_or_else(|| {
                    host_pos
                        .0
                        .saturating_add(hw)
                        .saturating_add(BESIDE_DOCK_GAP_LOGICAL_PX)
                });
            (right_edge, aligned_y)
        }
    };

    if let Some((mw, mh)) = mon_size {
        if mw > 0 && mh > 0 {
            return Some(clamp_layer_margins(
                f64::from(raw_x),
                f64::from(raw_y),
                f64::from(guest_size.0.max(1)),
                f64::from(guest_size.1.max(1)),
                f64::from(mw),
                f64::from(mh),
            ));
        }
    }

    Some((raw_x, raw_y))
}

/// Scale canonical logical dimensions `(base_w, base_h)` by user profile `scale` (`0.2..=2.5`).
#[inline]
pub fn scaled_logical_size(base_w: u32, base_h: u32, scale: f64) -> (u32, u32) {
    let s = normalize_scale(scale);
    let lw = ((f64::from(base_w.max(1)) * s).round().max(1.0)) as u32;
    let lh = ((f64::from(base_h.max(1)) * s).round().max(1.0)) as u32;
    (lw, lh)
}

/// Convert logical surface dimensions `(logical_w, logical_h)` and Wayland
/// `wp_fractional_scale_v1` `preferred_scale` (`scale * 120`, e.g. `320` for `2.6667x`)
/// into exact rounded physical buffer dimensions `((logical * scale_120 + 60) / 120).max(1)`.
#[inline]
pub const fn fractional_physical_size(
    logical_w: u32,
    logical_h: u32,
    scale_120: u32,
) -> (u32, u32) {
    let s = if scale_120 == 0 {
        FRACTIONAL_SCALE_DENOMINATOR as u64
    } else {
        scale_120 as u64
    };
    let pw = (((logical_w as u64) * s + 60) / 120) as u32;
    let ph = (((logical_h as u64) * s + 60) / 120) as u32;
    (if pw == 0 { 1 } else { pw }, if ph == 0 { 1 } else { ph })
}

/// Convert `wp_fractional_scale_v1` `scale_120` (`scale * 120`) to floating-point scale factor.
#[inline]
pub fn scale_factor_from_120(scale_120: u32) -> f32 {
    if scale_120 == 0 {
        1.0
    } else {
        (scale_120 as f32) / (FRACTIONAL_SCALE_DENOMINATOR as f32)
    }
}

/// Fallback derivation of output logical size from physical `wl_output` mode + integer scale
/// when `zxdg_output_manager_v1` is absent.
pub fn output_logical_size_from_mode(
    mode_w: i32,
    mode_h: i32,
    scale_factor: i32,
    rotated_90_or_270: bool,
) -> Option<(u32, u32)> {
    if mode_w <= 0 || mode_h <= 0 {
        return None;
    }
    let scale = scale_factor.max(1);
    let (phys_w, phys_h) = if rotated_90_or_270 {
        (mode_h, mode_w)
    } else {
        (mode_w, mode_h)
    };
    let lw = ((phys_w + scale / 2) / scale).max(1) as u32;
    let lh = ((phys_h + scale / 2) / scale).max(1) as u32;
    Some((lw, lh))
}

/// Compute the effective `wl_surface.set_input_region` rectangle list:
///
/// - Full logical surface while dragging or while inline chat is active.
/// - Empty region (`0` rects) when `click_through_locked` is enabled (100% click-through).
/// - Full logical surface fallback if `hit_mask` is unexpectedly empty while unlocked.
/// - Otherwise the compact **Analytic Hit-Mask** rectangles from `PetRenderer` (ADR 0007).
pub fn effective_input_region(
    hit_mask: &[LogicalRect],
    logical_w: u32,
    logical_h: u32,
    is_dragging: bool,
    inline_chat_active: bool,
    click_through_locked: bool,
) -> Vec<LogicalRect> {
    let full_rect = || {
        vec![LogicalRect::new(
            0,
            0,
            logical_w.max(1) as i32,
            logical_h.max(1) as i32,
        )]
    };

    if is_dragging || inline_chat_active {
        full_rect()
    } else if click_through_locked {
        Vec::new()
    } else if hit_mask.is_empty() {
        full_rect()
    } else {
        hit_mask.to_vec()
    }
}

/// Compute 1:1 cursor-locked layer margins `origin_pos + (current_ptr - anchor_ptr)`,
/// clamped to output edge-peek bounds.
///
/// - In `GrabCoordinateMode::FixedGrabOrigin` (Niri/Smithay), `origin_pos` is the drag-start margin.
/// - In `GrabCoordinateMode::LiveSurfaceOrigin` (wlroots), `origin_pos` is the compositor-acknowledged
///   current live surface margin.
pub fn absolute_layer_drag_pos(
    start_pos: (i32, i32),
    anchor_ptr: (f64, f64),
    current_ptr: (f64, f64),
    win_size: (f64, f64),
    mon_size: (f64, f64),
) -> (i32, i32) {
    let dx = if current_ptr.0.is_finite() && anchor_ptr.0.is_finite() {
        current_ptr.0 - anchor_ptr.0
    } else {
        0.0
    };
    let dy = if current_ptr.1.is_finite() && anchor_ptr.1.is_finite() {
        current_ptr.1 - anchor_ptr.1
    } else {
        0.0
    };
    clamp_layer_margins(
        f64::from(start_pos.0) + dx,
        f64::from(start_pos.1) + dy,
        win_size.0,
        win_size.1,
        mon_size.0,
        mon_size.1,
    )
}

/// Auto-classify the compositor's `Grab Coordinate Mode` from the first pointer motion `next_ptr`
/// observed after the compositor acknowledged an `applied_delta` margin move of `>= 6px` from `prev_ptr`.
///
/// - **Smithay / Niri (`FixedGrabOrigin`)**: `wl_pointer.motion` remains relative to the grab-start
///   surface origin, so `next_ptr ≈ prev_ptr + small_user_motion` (projection `>= -0.4`).
/// - **wlroots (`LiveSurfaceOrigin`)**: `wl_pointer.motion` shifts by `-applied_delta` when the live
///   layer margin moves, so `next_ptr ≈ prev_ptr - applied_delta + small_user_motion` (projection `<= -0.6`).
/// - Returns `None` if `|applied_delta| < 6px`, inputs are non-finite, or motion falls inside the
///   ambiguous `(-0.6, -0.4)` deadband.
pub fn classify_drag_coord_mode(
    prev_ptr: (f64, f64),
    applied_delta: (f64, f64),
    next_ptr: (f64, f64),
) -> Option<GrabCoordinateMode> {
    if !prev_ptr.0.is_finite()
        || !prev_ptr.1.is_finite()
        || !applied_delta.0.is_finite()
        || !applied_delta.1.is_finite()
        || !next_ptr.0.is_finite()
        || !next_ptr.1.is_finite()
    {
        return None;
    }

    let (dx, dy) = applied_delta;
    let delta_sq = dx * dx + dy * dy;
    if delta_sq < DRAG_THRESHOLD_LOGICAL_PX * DRAG_THRESHOLD_LOGICAL_PX {
        return None;
    }

    let shift_x = next_ptr.0 - prev_ptr.0;
    let shift_y = next_ptr.1 - prev_ptr.1;
    let projection = (shift_x * dx + shift_y * dy) / delta_sq;

    if projection <= -0.6 {
        Some(GrabCoordinateMode::LiveSurfaceOrigin)
    } else if projection >= -0.4 {
        Some(GrabCoordinateMode::FixedGrabOrigin)
    } else {
        None
    }
}

/// Output of feeding a pointer motion sample into [`LayerDragSession::on_motion`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DragStepOutcome {
    /// True on the exact motion sample that first crossed [`DRAG_THRESHOLD_LOGICAL_PX`].
    pub just_started_drag: bool,
    /// Newly auto-detected [`GrabCoordinateMode`], if classified on this step.
    pub detected_mode: Option<GrabCoordinateMode>,
    /// New layer margin `(x, y)` to commit, if changed (or on initial threshold crossing).
    pub new_margin: Option<(i32, i32)>,
    /// Whether the caller should request a compositor `wl_display.sync` ack for this commit.
    pub request_compositor_ack: bool,
}

#[derive(Debug, Clone, Copy)]
struct ProbeBaseline {
    prev_ptr: (f64, f64),
    applied_delta: (f64, f64),
    compositor_acked: bool,
}

/// Pure deterministic state machine driving 1:1 `Overlay Surface` dragging and
/// automatic `Grab Coordinate Mode` probing across Smithay/Niri and wlroots compositors.
#[derive(Debug, Clone)]
pub struct LayerDragSession {
    start_pos: (i32, i32),
    committed_pos: (i32, i32),
    anchor_ptr: (f64, f64),
    crossed_threshold: bool,
    probe: Option<ProbeBaseline>,
    live_step_in_flight: bool,
    pending_leave_since: Option<Instant>,
}

impl LayerDragSession {
    /// Start tracking a button-1 press on an `Overlay Surface` currently at `start_pos`.
    pub fn new(start_pos: (i32, i32), anchor_ptr: (f64, f64)) -> Self {
        Self {
            start_pos,
            committed_pos: start_pos,
            anchor_ptr,
            crossed_threshold: false,
            probe: None,
            live_step_in_flight: false,
            pending_leave_since: None,
        }
    }

    /// Returns `true` once pointer movement has reached `>= 6.0` logical pixels.
    #[inline]
    pub const fn crossed_threshold(&self) -> bool {
        self.crossed_threshold
    }

    /// Latest committed layer margin `(x, y)`.
    #[inline]
    pub const fn committed_pos(&self) -> (i32, i32) {
        self.committed_pos
    }

    /// Returns `true` while holding the drag armed across a transient wlroots `wl_pointer.leave`.
    #[inline]
    pub const fn is_pending_leave(&self) -> bool {
        self.pending_leave_since.is_some()
    }

    /// Remaining grace duration before a pending `wl_pointer.leave` finalizes the drag (`Duration::ZERO` once expired).
    #[inline]
    pub fn pending_leave_remaining(&self, now: Instant, grace: Duration) -> Option<Duration> {
        let since = self.pending_leave_since?;
        let elapsed = now.saturating_duration_since(since);
        Some(grace.saturating_sub(elapsed))
    }

    /// Returns `true` when a pending `wl_pointer.leave` has exceeded `grace` without re-entry or motion.
    #[inline]
    pub fn has_leave_grace_expired(&self, now: Instant, grace: Duration) -> bool {
        self.pending_leave_since
            .is_some_and(|since| now.saturating_duration_since(since) >= grace)
    }

    /// Handle `wl_pointer.leave` during an active button-1 drag session.
    ///
    /// On `OverlayMode::OverlaySurface` under `LiveSurfaceOrigin` or `Unprobed`, rapid cursor motion
    /// on wlroots can transiently outrun the surface's live margin or compact hit-mask before the
    /// compositor processes `set_margin` / expanded `set_input_region`; holding the drag armed for
    /// `grace` (`~250ms`) lets quick `Enter` / `Motion` re-entry continue 1:1 dragging cleanly.
    pub fn on_pointer_leave(
        &mut self,
        now: Instant,
        overlay_mode: OverlayMode,
        coord_mode: GrabCoordinateMode,
        grace: Duration,
    ) -> DragLeaveDecision {
        if overlay_mode == OverlayMode::OverlaySurface
            && matches!(
                coord_mode,
                GrabCoordinateMode::LiveSurfaceOrigin | GrabCoordinateMode::Unprobed
            )
            && !grace.is_zero()
        {
            let since = *self.pending_leave_since.get_or_insert(now);
            if now.saturating_duration_since(since) >= grace {
                self.pending_leave_since = None;
                DragLeaveDecision::EndImmediately
            } else {
                DragLeaveDecision::HoldInGrace {
                    deadline: since + grace,
                }
            }
        } else {
            self.pending_leave_since = None;
            DragLeaveDecision::EndImmediately
        }
    }

    /// Clear any pending `wl_pointer.leave` grace timer when the pointer re-enters the surface.
    #[inline]
    pub fn on_pointer_reenter(&mut self) {
        self.pending_leave_since = None;
    }

    /// Notify the drag tracker that the compositor processed the most recent margin commit
    /// (`wl_display.sync` or `wl_surface.frame` callback completed).
    pub fn on_compositor_ack(&mut self) {
        if let Some(probe) = &mut self.probe {
            probe.compositor_acked = true;
        }
        self.live_step_in_flight = false;
    }

    /// Process a `wl_pointer.motion` sample `pos` under `coord_mode` (updating `*coord_mode`
    /// in place if auto-probing classifies the compositor on this step).
    pub fn on_motion(
        &mut self,
        pos: (f64, f64),
        win_size: (f64, f64),
        mon_size: (f64, f64),
        coord_mode: &mut GrabCoordinateMode,
    ) -> DragStepOutcome {
        self.pending_leave_since = None;
        let mut outcome = DragStepOutcome {
            just_started_drag: false,
            detected_mode: None,
            new_margin: None,
            request_compositor_ack: false,
        };

        if !self.crossed_threshold {
            let dist = (pos.0 - self.anchor_ptr.0).hypot(pos.1 - self.anchor_ptr.1);
            if dist < DRAG_THRESHOLD_LOGICAL_PX {
                return outcome;
            }
            self.crossed_threshold = true;
            outcome.just_started_drag = true;
        }

        if *coord_mode == GrabCoordinateMode::Unprobed {
            if let Some(probe) = self.probe {
                if !probe.compositor_acked {
                    return outcome;
                }
                let Some(detected) =
                    classify_drag_coord_mode(probe.prev_ptr, probe.applied_delta, pos)
                else {
                    // Hold probe baseline steady for one more sample if inside (-0.6, -0.4) deadband.
                    return outcome;
                };
                self.probe = None;
                *coord_mode = detected;
                outcome.detected_mode = Some(detected);
            }
        }

        match *coord_mode {
            GrabCoordinateMode::FixedGrabOrigin => {
                let target = absolute_layer_drag_pos(
                    self.start_pos,
                    self.anchor_ptr,
                    pos,
                    win_size,
                    mon_size,
                );
                if target != self.committed_pos || outcome.just_started_drag {
                    self.committed_pos = target;
                    outcome.new_margin = Some(target);
                }
            }
            GrabCoordinateMode::LiveSurfaceOrigin => {
                if self.live_step_in_flight {
                    return outcome;
                }
                let target = absolute_layer_drag_pos(
                    self.committed_pos,
                    self.anchor_ptr,
                    pos,
                    win_size,
                    mon_size,
                );
                if target != self.committed_pos || outcome.just_started_drag {
                    let moved = target != self.committed_pos;
                    self.committed_pos = target;
                    self.live_step_in_flight = moved;
                    outcome.new_margin = Some(target);
                    outcome.request_compositor_ack = moved;
                }
            }
            GrabCoordinateMode::Unprobed => {
                // While Unprobed and probe.is_none(), committed_pos == start_pos.
                let origin = self.committed_pos;
                let target =
                    absolute_layer_drag_pos(origin, self.anchor_ptr, pos, win_size, mon_size);
                let delta = (
                    f64::from(target.0 - origin.0),
                    f64::from(target.1 - origin.1),
                );
                let significant = delta.0.hypot(delta.1) >= DRAG_THRESHOLD_LOGICAL_PX;
                if target != self.committed_pos || outcome.just_started_drag {
                    self.committed_pos = target;
                    outcome.new_margin = Some(target);
                    if significant {
                        self.probe = Some(ProbeBaseline {
                            prev_ptr: pos,
                            applied_delta: delta,
                            compositor_acked: false,
                        });
                        outcome.request_compositor_ack = true;
                    }
                }
            }
            GrabCoordinateMode::CompositorToplevelMove => {}
        }

        outcome
    }
}

/// Pure deterministic estimator computing smoothed logical `(vx, vy)` drag velocity (px/sec)
/// from committed surface margin updates, independent of compositor `Grab Coordinate Mode`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DragVelocityEstimator {
    last_pos: (i32, i32),
    vx: f32,
    vy: f32,
}

impl DragVelocityEstimator {
    /// Initialize velocity tracking from drag-start margin `start_pos`.
    pub const fn new(start_pos: (i32, i32)) -> Self {
        Self {
            last_pos: start_pos,
            vx: 0.0,
            vy: 0.0,
        }
    }

    /// Record a newly committed margin `new_pos` after `dt_secs` and return `(vx, vy)` in logical px/sec.
    pub fn on_position(&mut self, new_pos: (i32, i32), dt_secs: f32) -> (f32, f32) {
        if !dt_secs.is_finite() || dt_secs <= 0.0 {
            self.last_pos = new_pos;
            return (self.vx, self.vy);
        }
        let dt = dt_secs.clamp(0.004, 0.25);
        let raw_vx = ((new_pos.0 - self.last_pos.0) as f32 / dt).clamp(-6000.0, 6000.0);
        let raw_vy = ((new_pos.1 - self.last_pos.1) as f32 / dt).clamp(-6000.0, 6000.0);
        self.last_pos = new_pos;
        self.vx = self.vx * 0.25 + raw_vx * 0.75;
        self.vy = self.vy * 0.25 + raw_vy * 0.75;
        (self.vx, self.vy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surface_id_namespaces_and_layer_conversions_match_spec() {
        assert_eq!(SurfaceId::Main.namespace(), "kurocat-pet");
        assert_eq!(SurfaceId::VisitGuest.namespace(), "kurocat-visit-guest");
        assert_ne!(SurfaceId::Main.app_id(), SurfaceId::VisitGuest.app_id());
        assert_ne!(SurfaceId::Main.title(), SurfaceId::VisitGuest.title());

        for layer in [
            SurfaceLayer::Background,
            SurfaceLayer::Bottom,
            SurfaceLayer::Top,
            SurfaceLayer::Overlay,
        ] {
            let wlr: Layer = layer.into();
            assert_eq!(SurfaceLayer::from(wlr), layer);
        }
    }

    #[test]
    fn layer_for_pet_maps_always_on_top_and_fullscreen_yield() {
        // Default: always on top, does not yield -> Overlay
        assert_eq!(layer_for_pet(true, false), SurfaceLayer::Overlay);
        // Always on top, yields to fullscreen -> Top
        assert_eq!(layer_for_pet(true, true), SurfaceLayer::Top);
        // Not always on top -> Bottom (regardless of yield_on_fullscreen)
        assert_eq!(layer_for_pet(false, false), SurfaceLayer::Bottom);
        assert_eq!(layer_for_pet(false, true), SurfaceLayer::Bottom);
    }

    #[test]
    fn layers_for_visit_stack_orders_dual_cats_across_dock_modes() {
        // Stack: visiting guest on Overlay, host on Top
        assert_eq!(
            layers_for_visit_stack(GuestDockMode::Stack, true, true, false),
            (SurfaceLayer::Top, SurfaceLayer::Overlay)
        );
        assert_eq!(
            layers_for_visit_stack(GuestDockMode::Stack, false, true, false),
            (SurfaceLayer::Top, SurfaceLayer::Overlay)
        );

        // StackHostTop: host on Overlay, visiting guest on Top
        assert_eq!(
            layers_for_visit_stack(GuestDockMode::StackHostTop, false, true, false),
            (SurfaceLayer::Overlay, SurfaceLayer::Top)
        );

        // Free & CoType follow main_priority_on_top
        assert_eq!(
            layers_for_visit_stack(GuestDockMode::Free, true, true, false),
            (SurfaceLayer::Overlay, SurfaceLayer::Top)
        );
        assert_eq!(
            layers_for_visit_stack(GuestDockMode::Free, false, true, false),
            (SurfaceLayer::Top, SurfaceLayer::Overlay)
        );
        assert_eq!(
            layers_for_visit_stack(GuestDockMode::CoType, true, true, false),
            (SurfaceLayer::Overlay, SurfaceLayer::Top)
        );
        assert_eq!(
            layers_for_visit_stack(GuestDockMode::CoType, false, true, false),
            (SurfaceLayer::Top, SurfaceLayer::Overlay)
        );

        // Non-stacked side-by-side / edge modes keep both on Overlay
        for mode in [
            GuestDockMode::Beside,
            GuestDockMode::EdgeLeft,
            GuestDockMode::EdgeRight,
        ] {
            assert_eq!(
                layers_for_visit_stack(mode, true, true, false),
                (SurfaceLayer::Overlay, SurfaceLayer::Overlay)
            );
        }

        // Fullscreen yield never promotes either surface to Overlay
        assert_eq!(
            layers_for_visit_stack(GuestDockMode::Stack, false, true, true),
            (SurfaceLayer::Top, SurfaceLayer::Top)
        );
        assert_eq!(
            layers_for_visit_stack(GuestDockMode::StackHostTop, true, true, true),
            (SurfaceLayer::Top, SurfaceLayer::Top)
        );

        // Not always_on_top keeps both on Bottom (above wallpaper, below regular windows)
        assert_eq!(
            layers_for_visit_stack(GuestDockMode::Stack, false, false, false),
            (SurfaceLayer::Bottom, SurfaceLayer::Bottom)
        );
    }

    #[test]
    fn clamp_layer_margins_enforces_20_percent_and_40px_edge_peek_bounds() {
        // 315x330 window on 1920x1080 output:
        // keep_x = max(315 * 0.20 = 63, 40) = 63 -> min_x = -252, max_x = 1857
        // keep_y = max(330 * 0.20 = 66, 40) = 66 -> min_y = -264, max_y = 1014
        assert_eq!(
            clamp_layer_margins(500.0, 400.0, 315.0, 330.0, 1920.0, 1080.0),
            (500, 400)
        );
        assert_eq!(
            clamp_layer_margins(-999.0, -999.0, 315.0, 330.0, 1920.0, 1080.0),
            (-252, -264)
        );
        assert_eq!(
            clamp_layer_margins(5000.0, 5000.0, 315.0, 330.0, 1920.0, 1080.0),
            (1857, 1014)
        );

        // Small scaled window (120x120): 20% is 24px, so 40px floor kicks in!
        // keep = 40 -> min = -80, max_x = 1880, max_y = 1040
        assert_eq!(
            clamp_layer_margins(-500.0, -500.0, 120.0, 120.0, 1920.0, 1080.0),
            (-80, -80)
        );
        assert_eq!(
            clamp_layer_margins(5000.0, 5000.0, 120.0, 120.0, 1920.0, 1080.0),
            (1880, 1040)
        );

        // Degenerate / unknown monitor or NaN coordinates never panic
        assert_eq!(
            clamp_layer_margins(f64::NAN, f64::INFINITY, 315.0, 330.0, 1920.0, 1080.0),
            (0, 0)
        );
        assert_eq!(
            clamp_layer_margins(120.0, 240.0, 315.0, 330.0, 0.0, 0.0),
            (120, 240)
        );
    }

    #[test]
    fn origin_recovery_and_default_bottom_right_placement() {
        assert!(should_recover_origin(0, 0));
        assert!(!should_recover_origin(0, 10));
        assert!(!should_recover_origin(10, 0));
        assert!(!should_recover_origin(-50, 200));

        // 315x330 on 1920x1080 with (48, 64) padding -> (1557, 686)
        assert_eq!(
            default_bottom_right_logical(315, 330, 1920, 1080, 48, 64),
            (1557, 686)
        );
        // Niri 2.6667x logical 1440x900 output -> (1440 - 315 - 48, 900 - 330 - 64) = (1077, 506)
        assert_eq!(
            default_bottom_right_logical(315, 330, 1440, 900, 48, 64),
            (1077, 506)
        );
        // Tiny virtual output smaller than window + padding clamps cleanly to (0, 0)
        assert_eq!(
            default_bottom_right_logical(315, 330, 300, 300, 48, 64),
            (0, 0)
        );
    }

    #[test]
    fn fractional_physical_size_computes_exact_buffer_dimensions() {
        // 1.0x (120 / 120)
        assert_eq!(fractional_physical_size(315, 330, 120), (315, 330));
        // 1.25x (150 / 120) -> 315 * 1.25 = 393.75 -> 394; 330 * 1.25 = 412.5 -> 413
        assert_eq!(fractional_physical_size(315, 330, 150), (394, 413));
        // 1.5x (180 / 120) -> (473, 495)
        assert_eq!(fractional_physical_size(315, 330, 180), (473, 495));
        // 2.0x (240 / 120) -> (630, 660)
        assert_eq!(fractional_physical_size(315, 330, 240), (630, 660));
        // Niri 2.6667x (320 / 120) -> 315 * 8 / 3 = 840, 330 * 8 / 3 = 880!
        assert_eq!(fractional_physical_size(315, 330, 320), (840, 880));
        // Zero inputs clamp safely to >= 1px and default 1.0x scale
        assert_eq!(fractional_physical_size(0, 0, 0), (1, 1));
        assert!((scale_factor_from_120(320) - (8.0 / 3.0)).abs() < 1e-5);
        assert_eq!(scale_factor_from_120(0), 1.0);
    }

    #[test]
    fn grab_coordinate_mode_auto_probe_classifies_smithay_vs_wlroots() {
        // 1. Smithay / Niri (`FixedGrabOrigin`):
        // Surface moved (+24, +12), pointer stayed near prev_ptr or moved forward (+2, +1)
        assert_eq!(
            classify_drag_coord_mode((140.0, 160.0), (24.0, 12.0), (140.0, 160.0)),
            Some(GrabCoordinateMode::FixedGrabOrigin)
        );
        assert_eq!(
            classify_drag_coord_mode((140.0, 160.0), (24.0, 12.0), (142.5, 161.0)),
            Some(GrabCoordinateMode::FixedGrabOrigin)
        );

        // 2. wlroots (`LiveSurfaceOrigin`):
        // Surface moved (+24, +12), so surface-local pointer shifted by (-24, -12) (+ small motion)
        assert_eq!(
            classify_drag_coord_mode((140.0, 160.0), (24.0, 12.0), (116.0, 148.0)),
            Some(GrabCoordinateMode::LiveSurfaceOrigin)
        );
        assert_eq!(
            classify_drag_coord_mode((140.0, 160.0), (24.0, 12.0), (118.0, 149.5)),
            Some(GrabCoordinateMode::LiveSurfaceOrigin)
        );
        // Negative diagonal drag on wlroots
        assert_eq!(
            classify_drag_coord_mode((80.0, 95.0), (-18.0, -14.0), (97.5, 108.5)),
            Some(GrabCoordinateMode::LiveSurfaceOrigin)
        );

        // 3. Sub-threshold move (< 6px) returns None
        assert_eq!(
            classify_drag_coord_mode((100.0, 100.0), (3.0, 4.0), (100.0, 100.0)),
            None
        );

        // 4. Exact 50% ambiguous deadband returns None rather than misclassifying
        assert_eq!(
            classify_drag_coord_mode((140.0, 160.0), (20.0, 0.0), (130.0, 160.0)),
            None
        );

        // 5. Non-finite coordinates return None
        assert_eq!(
            classify_drag_coord_mode((f64::NAN, 0.0), (20.0, 0.0), (20.0, 0.0)),
            None
        );
    }

    #[test]
    fn absolute_layer_drag_pos_tracks_1_to_1_and_clamps_to_output() {
        let start = (1000, 600);
        let anchor = (150.0, 160.0);
        let win = (315.0, 330.0);
        let mon = (1920.0, 1080.0);

        // +45px right, -30px up -> (1045, 570)
        assert_eq!(
            absolute_layer_drag_pos(start, anchor, (195.0, 130.0), win, mon),
            (1045, 570)
        );

        // Dragging way off right/bottom clamps to edge-peek bounds (1857, 1014)
        assert_eq!(
            absolute_layer_drag_pos(start, anchor, (3000.0, 2000.0), win, mon),
            (1857, 1014)
        );
    }

    #[test]
    fn effective_input_region_switches_between_hit_mask_full_rect_and_click_through_lock() {
        let mask = vec![
            LogicalRect::new(40, 80, 120, 140),
            LogicalRect::new(160, 100, 90, 120),
        ];

        // Normal idle state -> exact pixel hit-mask
        assert_eq!(
            effective_input_region(&mask, 315, 330, false, false, false),
            mask
        );

        // Dragging or inline chat active -> full logical surface rect
        let full = vec![LogicalRect::new(0, 0, 315, 330)];
        assert_eq!(
            effective_input_region(&mask, 315, 330, true, false, false),
            full
        );
        assert_eq!(
            effective_input_region(&mask, 315, 330, false, true, true),
            full
        );

        // Click-through locked (not dragging, no inline chat) -> empty region
        assert!(effective_input_region(&mask, 315, 330, false, false, true).is_empty());

        // Empty hit-mask fallback when unlocked -> full logical surface rect
        assert_eq!(
            effective_input_region(&[], 315, 330, false, false, false),
            full
        );
    }

    #[test]
    fn guest_dock_positions_and_output_mode_fallback_behave_consistently() {
        let host_pos = (1400, 680);
        let size = (315, 330);
        let mon = Some((1920, 1080));

        assert_eq!(
            guest_dock_position(GuestDockMode::Free, host_pos, size, size, mon),
            None
        );
        // Beside prefers left of host when space >= 0: 1400 - 315 - 12 = 1073
        assert_eq!(
            guest_dock_position(GuestDockMode::Beside, host_pos, size, size, mon),
            Some((1073, 680))
        );
        // If host is near left edge (x = 20), Beside places guest on the right: 20 + 315 + 12 = 347
        assert_eq!(
            guest_dock_position(GuestDockMode::Beside, (20, 680), size, size, mon),
            Some((347, 680))
        );
        assert_eq!(
            guest_dock_position(GuestDockMode::EdgeLeft, host_pos, size, size, mon),
            Some((12, 680))
        );
        assert_eq!(
            guest_dock_position(GuestDockMode::EdgeRight, host_pos, size, size, mon),
            Some((1920 - 315 - 12, 680))
        );

        assert_eq!(scaled_logical_size(315, 330, 1.0), (315, 330));
        assert_eq!(scaled_logical_size(315, 330, 2.0), (630, 660));

        assert_eq!(
            output_logical_size_from_mode(3840, 2160, 2, false),
            Some((1920, 1080))
        );
        assert_eq!(
            output_logical_size_from_mode(3840, 2160, 2, true),
            Some((1080, 1920))
        );
        assert_eq!(output_logical_size_from_mode(0, 1080, 1, false), None);
    }

    #[test]
    fn drag_velocity_estimator_computes_logical_px_per_sec_and_handles_reversals() {
        let mut est = DragVelocityEstimator::new((1000, 600));
        // Move +30px right in 0.025s -> ~1200 px/s rightward
        let (vx1, vy1) = est.on_position((1030, 600), 0.025);
        assert!(vx1 > 700.0, "expected strong positive vx, got {vx1}");
        assert_eq!(vy1, 0.0);

        // Reverse -40px left in 0.025s -> strong negative vx
        let (vx2, _) = est.on_position((990, 600), 0.025);
        assert!(
            vx2 < -500.0,
            "expected strong negative vx on reversal, got {vx2}"
        );

        // Degenerate zero/NaN dt never produces NaN or infinity
        let (vx3, vy3) = est.on_position((1010, 610), 0.0);
        assert!(vx3.is_finite() && vy3.is_finite());
        let (vx4, vy4) = est.on_position((1020, 620), f32::NAN);
        assert!(vx4.is_finite() && vy4.is_finite());
    }

    #[test]
    fn simulated_drag_trajectories_track_1_to_1_on_both_smithay_and_wlroots() {
        let win = (315.0, 330.0);
        let mon = (1920.0, 1080.0);
        let start_margin = (1200, 650);
        let anchor_local = (150.0, 160.0);
        let initial_global = (
            f64::from(start_margin.0) + anchor_local.0,
            f64::from(start_margin.1) + anchor_local.1,
        );

        let global_offsets = [
            (2.0, 1.0),    // < 6px tap zone (no move yet)
            (18.0, -12.0), // crosses 6px threshold -> probe commit!
            (24.0, -15.0), // post-ack motion -> auto-classifies mode!
            (60.0, -40.0),
            (140.0, 85.0),
            (-320.0, -210.0), // reversal
            (-280.0, -195.0),
        ];

        // --- Simulation A: Smithay / Niri (`FixedGrabOrigin`) ---
        {
            let mut mode = GrabCoordinateMode::Unprobed;
            let mut session = LayerDragSession::new(start_margin, anchor_local);
            let mut live_margin = start_margin;

            for (idx, (gx_off, gy_off)) in global_offsets.iter().enumerate() {
                let global_cursor = (initial_global.0 + gx_off, initial_global.1 + gy_off);
                // Smithay always reports pointer coordinates relative to drag-start margin!
                let smithay_ptr = (
                    global_cursor.0 - f64::from(start_margin.0),
                    global_cursor.1 - f64::from(start_margin.1),
                );
                let step = session.on_motion(smithay_ptr, win, mon, &mut mode);
                if let Some(m) = step.new_margin {
                    live_margin = m;
                }
                if step.request_compositor_ack {
                    session.on_compositor_ack();
                }

                if idx == 0 {
                    assert!(!session.crossed_threshold());
                    assert_eq!(live_margin, start_margin);
                } else {
                    let expected = clamp_layer_margins(
                        global_cursor.0 - anchor_local.0,
                        global_cursor.1 - anchor_local.1,
                        win.0,
                        win.1,
                        mon.0,
                        mon.1,
                    );
                    assert_eq!(live_margin, expected, "Smithay mismatch at step {idx}");
                }
            }
            assert_eq!(mode, GrabCoordinateMode::FixedGrabOrigin);
        }

        // --- Simulation B: wlroots (`LiveSurfaceOrigin`) including pre-ack queued motion ---
        {
            let mut mode = GrabCoordinateMode::Unprobed;
            let mut session = LayerDragSession::new(start_margin, anchor_local);
            let mut compositor_margin = start_margin;

            for (idx, (gx_off, gy_off)) in global_offsets.iter().enumerate() {
                let global_cursor = (initial_global.0 + gx_off, initial_global.1 + gy_off);
                // wlroots reports pointer coordinates relative to the live compositor margin!
                let wlroots_ptr = (
                    global_cursor.0 - f64::from(compositor_margin.0),
                    global_cursor.1 - f64::from(compositor_margin.1),
                );
                let step = session.on_motion(wlroots_ptr, win, mon, &mut mode);

                if let Some(pending_margin) = step.new_margin {
                    if step.request_compositor_ack {
                        // Inject a stale pre-ack motion event (still relative to old compositor_margin!)
                        // to verify zero oscillation / zero double-counting!
                        let stale_ptr = (wlroots_ptr.0 + 1.0, wlroots_ptr.1 + 1.0);
                        let gated = session.on_motion(stale_ptr, win, mon, &mut mode);
                        assert_eq!(gated.new_margin, None);

                        // Now compositor applies margin and sends sync ack
                        compositor_margin = pending_margin;
                        session.on_compositor_ack();
                    } else {
                        compositor_margin = pending_margin;
                    }
                }

                if idx == 0 {
                    assert!(!session.crossed_threshold());
                    assert_eq!(compositor_margin, start_margin);
                } else {
                    let expected = clamp_layer_margins(
                        global_cursor.0 - anchor_local.0,
                        global_cursor.1 - anchor_local.1,
                        win.0,
                        win.1,
                        mon.0,
                        mon.1,
                    );
                    assert_eq!(
                        compositor_margin, expected,
                        "wlroots mismatch at step {idx}"
                    );
                }
            }
            assert_eq!(mode, GrabCoordinateMode::LiveSurfaceOrigin);
        }
    }

    #[test]
    fn wlroots_live_surface_origin_and_unprobed_tolerate_transient_pointer_leave_and_expire_cleanly(
    ) {
        let start_margin = (500, 400);
        let anchor_local = (150.0, 160.0);
        let win = (315.0, 330.0);
        let mon = (1920.0, 1080.0);
        let t0 = Instant::now();

        // 1. LiveSurfaceOrigin fast drag: transient Leave holds in grace, quick re-entry resumes 1:1 tracking!
        let mut mode = GrabCoordinateMode::LiveSurfaceOrigin;
        let mut session = LayerDragSession::new(start_margin, anchor_local);
        let step1 = session.on_motion((240.0, 160.0), win, mon, &mut mode);
        assert!(step1.just_started_drag);
        assert_eq!(step1.new_margin, Some((590, 400)));

        // Cursor temporarily outruns surface before margin ack -> Leave arrives at t0 + 10ms
        let leave_at = t0 + Duration::from_millis(10);
        assert_eq!(
            session.on_pointer_leave(
                leave_at,
                OverlayMode::OverlaySurface,
                mode,
                DRAG_LEAVE_GRACE_DURATION
            ),
            DragLeaveDecision::HoldInGrace {
                deadline: leave_at + DRAG_LEAVE_GRACE_DURATION
            }
        );
        assert!(session.is_pending_leave());
        assert!(!session.has_leave_grace_expired(
            leave_at + Duration::from_millis(80),
            DRAG_LEAVE_GRACE_DURATION
        ));
        assert_eq!(
            clamp_poll_timeout_for_drag_grace(
                Some(Duration::from_secs(2)),
                session.pending_leave_remaining(
                    leave_at + Duration::from_millis(50),
                    DRAG_LEAVE_GRACE_DURATION
                )
            ),
            Some(Duration::from_millis(200))
        );

        // Compositor applies margin (590, 400) & re-enters surface at t0 + 25ms with global cursor at (860, 560)
        // -> surface-local pos = (860 - 590, 560 - 400) = (270.0, 160.0)
        session.on_compositor_ack();
        session.on_pointer_reenter();
        assert!(!session.is_pending_leave());
        let step2 = session.on_motion((270.0, 160.0), win, mon, &mut mode);
        // Exact 1:1 target: global (860, 560) - anchor (150, 160) = (710, 400)
        assert_eq!(step2.new_margin, Some((710, 400)));
        session.on_compositor_ack();

        // 2. If pointer leaves and stays gone past DRAG_LEAVE_GRACE_DURATION without motion, grace expires cleanly
        let second_leave = t0 + Duration::from_millis(100);
        assert!(matches!(
            session.on_pointer_leave(
                second_leave,
                OverlayMode::OverlaySurface,
                mode,
                DRAG_LEAVE_GRACE_DURATION
            ),
            DragLeaveDecision::HoldInGrace { .. }
        ));
        assert!(session.has_leave_grace_expired(
            second_leave + DRAG_LEAVE_GRACE_DURATION,
            DRAG_LEAVE_GRACE_DURATION
        ));
        assert_eq!(
            session.pending_leave_remaining(
                second_leave + DRAG_LEAVE_GRACE_DURATION + Duration::from_millis(15),
                DRAG_LEAVE_GRACE_DURATION
            ),
            Some(Duration::ZERO)
        );

        // 3. Unprobed pre-threshold fast jump outside compact hit-mask also holds in grace
        let mut unprobed = LayerDragSession::new(start_margin, anchor_local);
        assert!(matches!(
            unprobed.on_pointer_leave(
                t0,
                OverlayMode::OverlaySurface,
                GrabCoordinateMode::Unprobed,
                DRAG_LEAVE_GRACE_DURATION
            ),
            DragLeaveDecision::HoldInGrace { .. }
        ));

        // 4. FixedGrabOrigin (Smithay/Niri) and GracefulFallback (xdg_toplevel) end immediately on Leave
        let mut smithay_drag = LayerDragSession::new(start_margin, anchor_local);
        assert_eq!(
            smithay_drag.on_pointer_leave(
                t0,
                OverlayMode::OverlaySurface,
                GrabCoordinateMode::FixedGrabOrigin,
                DRAG_LEAVE_GRACE_DURATION
            ),
            DragLeaveDecision::EndImmediately
        );
        let mut fallback_drag = LayerDragSession::new(start_margin, anchor_local);
        assert_eq!(
            fallback_drag.on_pointer_leave(
                t0,
                OverlayMode::GracefulFallback,
                GrabCoordinateMode::CompositorToplevelMove,
                DRAG_LEAVE_GRACE_DURATION
            ),
            DragLeaveDecision::EndImmediately
        );
    }
}
