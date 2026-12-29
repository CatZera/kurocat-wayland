//! Pure single-surface `xdg_popup` **Pet Context Menu** positioner, lifecycle controller,
//! and presentation coordinator (ADR 0011).

use kurocat_core::ContextMenuState;
use kurocat_render::{
    layout_context_menu, LogicalRect, PetRenderer, PresentError, PresentGeometry, PresentSurfaceId,
    SurfacePresenter,
};
use smithay_client_toolkit::shell::xdg::XdgPositioner;
use wayland_protocols::xdg::shell::client::xdg_positioner::{
    Anchor as PositionerAnchor, ConstraintAdjustment, Gravity as PositionerGravity,
};

use crate::geometry::{fractional_physical_size, scale_factor_from_120, SurfaceId};

/// Wayland parent surface role to which the single `xdg_popup` attaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PopupParentKind {
    /// Attached via `Popup::from_surface(None, ...)` + `LayerSurface::get_popup(popup.xdg_popup())`.
    LayerSurface,
    /// Attached via `Popup::from_surface(Some(window.xdg_surface()), ...)` under **Graceful Fallback**.
    XdgToplevel,
}

/// Returns `true` when a parent surface is ready to host an `xdg_popup` without risking an
/// `invalid_popup_parent` Wayland protocol error on strict compositors (GNOME Mutter / KDE KWin).
///
/// Under `xdg-shell`, a parent `xdg_toplevel` (or `zwlr_layer_surface_v1`) must not only have
/// received its initial `configure`, it must also be visible and have committed at least one
/// non-null buffer (`has_presented_buffer`) so the parent is genuinely mapped on screen.
#[inline]
pub const fn can_attach_popup_to_parent(
    parent_visible: bool,
    parent_configured: bool,
    parent_has_presented_buffer: bool,
    click_through_locked: bool,
    has_xdg_shell: bool,
) -> bool {
    parent_visible
        && parent_configured
        && parent_has_presented_buffer
        && !click_through_locked
        && has_xdg_shell
}

/// Returns `true` when opening a popup on `parent_kind` should temporarily promote the parent's
/// keyboard interactivity (`true` for `LayerSurface` so child popups receive arrow/Enter/Esc keys;
/// `false` for `XdgToplevel` so an asynchronous `xdg_activation_v1` on the parent toplevel never
/// races with or cancels `xdg_popup.grab` on GNOME Mutter or KDE KWin).
#[inline]
pub const fn should_promote_parent_keyboard_for_popup(parent_kind: PopupParentKind) -> bool {
    matches!(parent_kind, PopupParentKind::LayerSurface)
}

/// Returns `true` when `xdg_popup.grab(seat, serial)` should be requested (`has_seat && serial != 0`),
/// preventing strict compositors from immediately dismissing popups passed a synthetic `0` serial.
#[inline]
pub const fn should_grab_popup_with_serial(has_seat: bool, serial: u32) -> bool {
    has_seat && serial != 0
}

/// Cursor-anchored `XdgPositioner` parameters for placing or repositioning the single `xdg_popup`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PopupPositionerSpec {
    pub width: i32,
    pub height: i32,
    pub anchor_rect: LogicalRect,
    pub anchor: PositionerAnchor,
    pub gravity: PositionerGravity,
    pub constraint_adjustment: ConstraintAdjustment,
    pub reactive: bool,
}

/// Compute `XdgPositioner` parameters anchored to `(cursor_x, cursor_y)` on `parent_size`
/// with `BottomRight` anchor/gravity and full `FlipX | FlipY | SlideX | SlideY` edge constraints.
pub fn compute_popup_positioner_spec(
    cursor_x: f64,
    cursor_y: f64,
    parent_size: (u32, u32),
    popup_size: (u32, u32),
    wm_base_version: u32,
) -> PopupPositionerSpec {
    let parent_w = (parent_size.0.max(1) as i32).max(1);
    let parent_h = (parent_size.1.max(1) as i32).max(1);
    let width = (popup_size.0.max(1) as i32).max(1);
    let height = (popup_size.1.max(1) as i32).max(1);

    let ax = if cursor_x.is_finite() {
        (cursor_x.round() as i32).clamp(0, parent_w - 1)
    } else {
        0
    };
    let ay = if cursor_y.is_finite() {
        (cursor_y.round() as i32).clamp(0, parent_h - 1)
    } else {
        0
    };

    PopupPositionerSpec {
        width,
        height,
        anchor_rect: LogicalRect::new(ax, ay, 1, 1),
        anchor: PositionerAnchor::BottomRight,
        gravity: PositionerGravity::BottomRight,
        constraint_adjustment: ConstraintAdjustment::SlideX
            | ConstraintAdjustment::SlideY
            | ConstraintAdjustment::FlipX
            | ConstraintAdjustment::FlipY,
        reactive: wm_base_version >= 3,
    }
}

/// Apply [`PopupPositionerSpec`] onto a live Wayland [`XdgPositioner`].
pub fn apply_popup_positioner_spec(positioner: &XdgPositioner, spec: &PopupPositionerSpec) {
    positioner.set_size(spec.width, spec.height);
    positioner.set_anchor_rect(
        spec.anchor_rect.x,
        spec.anchor_rect.y,
        spec.anchor_rect.width,
        spec.anchor_rect.height,
    );
    positioner.set_anchor(spec.anchor);
    positioner.set_gravity(spec.gravity);
    positioner.set_constraint_adjustment(spec.constraint_adjustment);
    if spec.reactive && wayland_client::Proxy::version(&**positioner) >= 3 {
        positioner.set_reactive();
    }
}

/// Double-buffered presentation flags for an active `xdg_popup` (split from `handle` for disjoint borrows).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PopupPresentState {
    pub logical_width: u32,
    pub logical_height: u32,
    pub configured: bool,
    pub awaiting_reposition_token: Option<u32>,
    pub needs_redraw: bool,
    pub force_immediate_present: bool,
    pub frame_callback_pending: bool,
}

impl PopupPresentState {
    pub fn new(logical_size: (u32, u32)) -> Self {
        Self {
            logical_width: logical_size.0.max(1),
            logical_height: logical_size.1.max(1),
            configured: false,
            awaiting_reposition_token: None,
            needs_redraw: true,
            force_immediate_present: true,
            frame_callback_pending: false,
        }
    }
}

/// Tracked state for the single currently active `xdg_popup`.
#[derive(Debug)]
pub struct ActivePopupSlot<P> {
    pub generation: u64,
    pub parent_surface: SurfaceId,
    pub parent_kind: PopupParentKind,
    pub anchor_cursor: (f64, f64),
    pub menu: ContextMenuState,
    pub present: PopupPresentState,
    pub pressed_button: Option<u32>,
    pub handle: P,
}

/// Action required on the underlying Wayland popup after [`PopupSlotController::update_menu`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopupUpdatePlan {
    /// Menu state did not change.
    Noop,
    /// Hover, keyboard focus, or checkmarks changed without resizing; redraw `wl_shm` immediately.
    RedrawInPlace,
    /// Inline accordion expanded or collapsed, changing `(width, height)`; reposition & resize single popup.
    RepositionAndResize {
        spec: PopupPositionerSpec,
        token: u32,
        wait_for_configure: bool,
    },
}

/// Enforces the single-popup invariant, generation-tagged `configure`/`done` matching,
/// and inline-accordion `reposition` transitions across `OverlaySurface` and `GracefulFallback` modes.
#[derive(Debug)]
pub struct PopupSlotController<P> {
    active: Option<ActivePopupSlot<P>>,
    next_generation: u64,
    next_reposition_token: u32,
}

impl<P> Default for PopupSlotController<P> {
    fn default() -> Self {
        Self::new()
    }
}

impl<P> PopupSlotController<P> {
    pub const fn new() -> Self {
        Self {
            active: None,
            next_generation: 1,
            next_reposition_token: 1,
        }
    }

    #[inline]
    pub const fn is_open(&self) -> bool {
        self.active.is_some()
    }

    #[inline]
    pub fn active(&self) -> Option<&ActivePopupSlot<P>> {
        self.active.as_ref()
    }

    #[inline]
    pub fn active_mut(&mut self) -> Option<&mut ActivePopupSlot<P>> {
        self.active.as_mut()
    }

    #[inline]
    pub fn parent_surface(&self) -> Option<SurfaceId> {
        self.active.as_ref().map(|s| s.parent_surface)
    }

    #[inline]
    pub fn parent_kind(&self) -> Option<PopupParentKind> {
        self.active.as_ref().map(|s| s.parent_kind)
    }

    /// Reserve the next unique popup generation token (`>= 1`).
    pub fn allocate_generation(&mut self) -> u64 {
        let gen = self.next_generation;
        self.next_generation = self.next_generation.saturating_add(1);
        gen
    }

    /// Remove and return the active popup slot so the caller destroys it strictly before
    /// creating a replacement popup or unmapping its parent surface.
    pub fn take_active(&mut self) -> Option<ActivePopupSlot<P>> {
        self.active.take()
    }

    /// Install a newly created popup slot (asserting/enforcing the single-popup invariant by
    /// dropping any residual slot first if the caller did not already call [`Self::take_active`]).
    #[allow(clippy::too_many_arguments)]
    pub fn install_opened(
        &mut self,
        generation: u64,
        parent_surface: SurfaceId,
        parent_kind: PopupParentKind,
        anchor_cursor: (f64, f64),
        logical_size: (u32, u32),
        menu: ContextMenuState,
        handle: P,
    ) -> Option<ActivePopupSlot<P>> {
        let replaced = self.active.take();
        self.active = Some(ActivePopupSlot {
            generation,
            parent_surface,
            parent_kind,
            anchor_cursor,
            menu,
            present: PopupPresentState::new(logical_size),
            pressed_button: None,
            handle,
        });
        replaced
    }

    /// Record `PopupHandler::configure` for `generation`, unlocking `wl_shm` presentation.
    ///
    /// Note: unrelated `ConfigureKind::Reactive` configures (`reposition_token == None`) do NOT
    /// clear an in-flight `awaiting_reposition_token`; presentation stays gated until a matching
    /// `Reposition { token >= pending }` arrives (initial open starts with `awaiting_reposition_token == None`).
    pub fn on_configure(&mut self, generation: u64, reposition_token: Option<u32>) -> bool {
        let Some(slot) = self.active.as_mut() else {
            return false;
        };
        if slot.generation != generation {
            return false;
        };
        slot.present.configured = true;
        if let Some(tok) = reposition_token {
            if slot
                .present
                .awaiting_reposition_token
                .is_some_and(|pending| tok >= pending)
            {
                slot.present.awaiting_reposition_token = None;
            }
        }
        slot.present.needs_redraw = true;
        slot.present.force_immediate_present = true;
        true
    }

    /// Clear `awaiting_reposition_token` if dispatching `xdg_popup.reposition` failed locally
    /// (e.g. `XdgPositioner::new` error) so the popup can never be permanently wedged.
    pub fn cancel_pending_reposition(&mut self) {
        if let Some(slot) = self.active.as_mut() {
            slot.present.awaiting_reposition_token = None;
        }
    }

    /// Record `PopupHandler::done` (compositor outside-click or `Esc` dismissal) for `generation`.
    ///
    /// Ignores stale `done` events from an already-replaced generation so a newly opened popup
    /// is never accidentally dismissed.
    pub fn on_done(&mut self, generation: u64) -> Option<ActivePopupSlot<P>> {
        if self
            .active
            .as_ref()
            .is_some_and(|slot| slot.generation == generation)
        {
            self.active.take()
        } else {
            None
        }
    }

    /// Update the active popup's [`ContextMenuState`], planning either an immediate in-place
    /// `wl_shm` redraw or an inline-accordion `xdg_popup.reposition` resize.
    pub fn update_menu(
        &mut self,
        next_menu: ContextMenuState,
        parent_size: (u32, u32),
        wm_base_version: u32,
        popup_version: u32,
    ) -> PopupUpdatePlan {
        let Some(slot) = self.active.as_mut() else {
            return PopupUpdatePlan::Noop;
        };

        let layout = layout_context_menu(&next_menu);
        let (new_w, new_h) = layout.logical_size();

        if (new_w, new_h) != (slot.present.logical_width, slot.present.logical_height) {
            slot.present.logical_width = new_w;
            slot.present.logical_height = new_h;
            slot.menu = next_menu;
            slot.present.needs_redraw = true;
            slot.present.force_immediate_present = true;

            let token = self.next_reposition_token;
            self.next_reposition_token = self.next_reposition_token.wrapping_add(1).max(1);
            let spec = compute_popup_positioner_spec(
                slot.anchor_cursor.0,
                slot.anchor_cursor.1,
                parent_size,
                (new_w, new_h),
                wm_base_version,
            );
            let wait_for_configure = popup_version >= 3;
            if wait_for_configure {
                slot.present.awaiting_reposition_token = Some(token);
            } else {
                slot.present.awaiting_reposition_token = None;
            }
            PopupUpdatePlan::RepositionAndResize {
                spec,
                token,
                wait_for_configure,
            }
        } else if slot.menu != next_menu {
            slot.menu = next_menu;
            slot.present.needs_redraw = true;
            slot.present.force_immediate_present = true;
            PopupUpdatePlan::RedrawInPlace
        } else {
            PopupUpdatePlan::Noop
        }
    }
}

/// Internal seam staging pending double-buffered `xdg_popup` surface state around [`SurfacePresenter`].
pub(crate) trait WaylandPopupPresentTarget: SurfacePresenter {
    fn stage_full_input_region(&mut self, logical_w: u32, logical_h: u32);
    fn stage_viewport_and_scale(&mut self, logical_w: u32, logical_h: u32);
    fn stage_popup_window_geometry(&mut self, logical_w: u32, logical_h: u32);
    fn stage_frame_callback(&mut self);
}

pub(crate) fn coordinate_popup_present(
    menu: &ContextMenuState,
    present: &mut PopupPresentState,
    present_id: PresentSurfaceId,
    scale_120: u32,
    renderer: &mut dyn PetRenderer,
    target: &mut dyn WaylandPopupPresentTarget,
) -> Result<bool, PresentError> {
    if !present.configured
        || present.awaiting_reposition_token.is_some()
        || !present.needs_redraw
        || (present.frame_callback_pending && !present.force_immediate_present)
    {
        return Ok(false);
    }

    let logical_w = present.logical_width.max(1);
    let logical_h = present.logical_height.max(1);
    let (phys_w, phys_h) = fractional_physical_size(logical_w, logical_h, scale_120);
    let scale = scale_factor_from_120(scale_120);
    let geometry = PresentGeometry {
        surface_id: present_id,
        physical_width: phys_w,
        physical_height: phys_h,
        logical_width: logical_w as i32,
        logical_height: logical_h as i32,
        scale,
    };

    target.stage_full_input_region(logical_w, logical_h);
    target.stage_viewport_and_scale(logical_w, logical_h);
    target.stage_popup_window_geometry(logical_w, logical_h);
    if !present.frame_callback_pending {
        target.stage_frame_callback();
        present.frame_callback_pending = true;
    }

    renderer.present_context_menu(menu, geometry, target)?;

    present.needs_redraw = false;
    present.force_immediate_present = false;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    use kurocat_core::{ContextMenuSection, ContextMenuTarget, DaemonSnapshot};
    use kurocat_render::TinySkia2dRenderer;

    #[derive(Debug)]
    struct RecordingPopupHandle {
        gen: u64,
        kind: PopupParentKind,
        log: Rc<RefCell<Vec<String>>>,
    }

    impl Drop for RecordingPopupHandle {
        fn drop(&mut self) {
            self.log
                .borrow_mut()
                .push(format!("destroy_popup:{}:{:?}", self.gen, self.kind));
        }
    }

    #[derive(Default)]
    struct MockPopupPresentTarget {
        ops: Vec<String>,
        commits: usize,
        last_buffer_size: Option<(u32, u32)>,
        last_geometry: Option<(u32, u32)>,
        argb_bytes: Vec<u8>,
    }

    impl SurfacePresenter for MockPopupPresentTarget {
        fn present_shm_argb8888(
            &mut self,
            physical_w: u32,
            physical_h: u32,
            fill_argb_le: &mut dyn FnMut(&mut [u8]),
        ) -> Result<(), PresentError> {
            self.ops.push("present_shm_commit".to_string());
            self.argb_bytes
                .resize((physical_w as usize) * (physical_h as usize) * 4, 0);
            fill_argb_le(&mut self.argb_bytes);
            self.last_buffer_size = Some((physical_w, physical_h));
            self.commits += 1;
            Ok(())
        }
    }

    impl WaylandPopupPresentTarget for MockPopupPresentTarget {
        fn stage_full_input_region(&mut self, logical_w: u32, logical_h: u32) {
            self.ops
                .push(format!("input_region:{logical_w}x{logical_h}"));
        }

        fn stage_viewport_and_scale(&mut self, logical_w: u32, logical_h: u32) {
            self.ops.push(format!("viewport:{logical_w}x{logical_h}"));
        }

        fn stage_popup_window_geometry(&mut self, logical_w: u32, logical_h: u32) {
            self.last_geometry = Some((logical_w, logical_h));
            self.ops
                .push(format!("window_geometry:{logical_w}x{logical_h}"));
        }

        fn stage_frame_callback(&mut self) {
            self.ops.push("frame_callback".to_string());
        }
    }

    #[test]
    fn positioner_spec_anchors_at_clamped_cursor_with_bottom_right_and_flip_slide_constraints() {
        let spec = compute_popup_positioner_spec(148.4, 172.6, (315, 330), (272, 375), 5);
        assert_eq!(spec.width, 272);
        assert_eq!(spec.height, 375);
        assert_eq!(spec.anchor_rect, LogicalRect::new(148, 173, 1, 1));
        assert_eq!(spec.anchor, PositionerAnchor::BottomRight);
        assert_eq!(spec.gravity, PositionerGravity::BottomRight);
        assert_eq!(
            spec.constraint_adjustment,
            ConstraintAdjustment::SlideX
                | ConstraintAdjustment::SlideY
                | ConstraintAdjustment::FlipX
                | ConstraintAdjustment::FlipY
        );
        assert!(spec.reactive);

        // Edge / negative / out-of-bounds / NaN cursor coordinates clamp strictly inside parent bounds
        let clamped_hi = compute_popup_positioner_spec(999.0, 999.0, (315, 330), (272, 375), 2);
        assert_eq!(clamped_hi.anchor_rect, LogicalRect::new(314, 329, 1, 1));
        assert!(!clamped_hi.reactive);

        let clamped_lo = compute_popup_positioner_spec(-15.0, f64::NAN, (315, 330), (272, 189), 6);
        assert_eq!(clamped_lo.anchor_rect, LogicalRect::new(0, 0, 1, 1));
        assert!(clamped_lo.reactive);
    }

    #[test]
    fn single_popup_invariant_layer_vs_toplevel_parent_transitions_reposition_and_popup_done() {
        let log: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let mut ctrl: PopupSlotController<RecordingPopupHandle> = PopupSlotController::new();
        let snap = DaemonSnapshot::default();
        let mut renderer = TinySkia2dRenderer::new_headless_empty();
        let mut target = MockPopupPresentTarget::default();

        // 1. Open Main popup on LayerSurface (OverlaySurface mode)
        let main_menu = ContextMenuState::new(ContextMenuTarget::Main, &snap);
        let main_size = layout_context_menu(&main_menu).logical_size();
        let gen1 = ctrl.allocate_generation();
        assert_eq!(gen1, 1);
        assert!(ctrl
            .install_opened(
                gen1,
                SurfaceId::Main,
                PopupParentKind::LayerSurface,
                (160.0, 180.0),
                main_size,
                main_menu,
                RecordingPopupHandle {
                    gen: gen1,
                    kind: PopupParentKind::LayerSurface,
                    log: Rc::clone(&log),
                },
            )
            .is_none());
        assert!(ctrl.is_open());
        assert_eq!(ctrl.parent_surface(), Some(SurfaceId::Main));
        assert_eq!(ctrl.parent_kind(), Some(PopupParentKind::LayerSurface));

        // Before initial configure, buffer presentation is gated (zero unconfigured_buffer error)
        {
            let slot = ctrl.active_mut().unwrap();
            assert!(!coordinate_popup_present(
                &slot.menu,
                &mut slot.present,
                PresentSurfaceId(101),
                240,
                &mut renderer,
                &mut target,
            )
            .unwrap());
        }
        assert_eq!(target.commits, 0);

        // Initial configure unlocks crisp 2.0x (scale_120 = 240) wl_shm presentation
        assert!(ctrl.on_configure(gen1, None));
        {
            let slot = ctrl.active_mut().unwrap();
            assert!(coordinate_popup_present(
                &slot.menu,
                &mut slot.present,
                PresentSurfaceId(101),
                240,
                &mut renderer,
                &mut target,
            )
            .unwrap());
        }
        assert_eq!(target.commits, 1);
        assert_eq!(
            target.last_buffer_size,
            Some((main_size.0 * 2, main_size.1 * 2))
        );
        assert_eq!(target.last_geometry, Some(main_size));

        // 2. Inline accordion expansion plans RepositionAndResize on the SAME single popup
        let mut expanded_menu = ctrl.active().unwrap().menu.clone();
        expanded_menu.toggle_section(ContextMenuSection::Breed, &snap);
        let expanded_size = layout_context_menu(&expanded_menu).logical_size();
        let plan = ctrl.update_menu(expanded_menu, (315, 330), 5, 5);
        match plan {
            PopupUpdatePlan::RepositionAndResize {
                spec,
                token,
                wait_for_configure,
            } => {
                assert_eq!(token, 1);
                assert!(wait_for_configure);
                assert_eq!((spec.width as u32, spec.height as u32), expanded_size);
                assert_eq!(spec.anchor_rect, LogicalRect::new(160, 180, 1, 1));
            }
            other => panic!("expected RepositionAndResize, got {other:?}"),
        }

        // Gated until reposition configure arrives, then presents resized buffer atomically
        {
            let slot = ctrl.active_mut().unwrap();
            assert!(!coordinate_popup_present(
                &slot.menu,
                &mut slot.present,
                PresentSurfaceId(101),
                240,
                &mut renderer,
                &mut target,
            )
            .unwrap());
        }
        assert!(ctrl.on_configure(gen1, Some(1)));
        {
            let slot = ctrl.active_mut().unwrap();
            assert!(coordinate_popup_present(
                &slot.menu,
                &mut slot.present,
                PresentSurfaceId(101),
                240,
                &mut renderer,
                &mut target,
            )
            .unwrap());
        }
        assert_eq!(target.commits, 2);
        assert_eq!(target.last_geometry, Some(expanded_size));

        // 3. Opening a second popup (e.g. Guest on XdgToplevel under GracefulFallback)
        //    strictly destroys the prior popup FIRST (single-popup invariant!)
        drop(ctrl.take_active());
        log.borrow_mut().push("attach_second_popup".to_string());
        let guest_menu = ContextMenuState::new(ContextMenuTarget::Guest, &snap);
        let guest_size = layout_context_menu(&guest_menu).logical_size();
        let gen2 = ctrl.allocate_generation();
        assert_eq!(gen2, 2);
        ctrl.install_opened(
            gen2,
            SurfaceId::VisitGuest,
            PopupParentKind::XdgToplevel,
            (90.0, 120.0),
            guest_size,
            guest_menu,
            RecordingPopupHandle {
                gen: gen2,
                kind: PopupParentKind::XdgToplevel,
                log: Rc::clone(&log),
            },
        );
        assert_eq!(ctrl.parent_surface(), Some(SurfaceId::VisitGuest));
        assert_eq!(ctrl.parent_kind(), Some(PopupParentKind::XdgToplevel));
        assert_eq!(
            *log.borrow(),
            vec![
                "destroy_popup:1:LayerSurface".to_string(),
                "attach_second_popup".to_string(),
            ]
        );

        // Stale PopupDone from generation 1 is ignored and does NOT dismiss generation 2!
        assert!(ctrl.on_done(gen1).is_none());
        assert!(ctrl.is_open());

        // Matching PopupHandler::done for generation 2 dismisses and destroys popup cleanly
        log.borrow_mut().clear();
        let dismissed = ctrl.on_done(gen2);
        assert!(dismissed.is_some());
        drop(dismissed);
        assert!(!ctrl.is_open());
        assert_eq!(
            *log.borrow(),
            vec!["destroy_popup:2:XdgToplevel".to_string()]
        );
    }

    #[test]
    fn hover_focus_redraws_in_place_without_reposition_and_click_through_lock_preserves_empty_region(
    ) {
        use crate::geometry::effective_input_region;
        use kurocat_core::ContextMenuKey;

        let log: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let mut ctrl: PopupSlotController<RecordingPopupHandle> = PopupSlotController::new();
        let snap = DaemonSnapshot::default();
        let menu = ContextMenuState::new(ContextMenuTarget::Main, &snap);
        let size = layout_context_menu(&menu).logical_size();
        let gen = ctrl.allocate_generation();
        ctrl.install_opened(
            gen,
            SurfaceId::Main,
            PopupParentKind::LayerSurface,
            (100.0, 100.0),
            size,
            menu.clone(),
            RecordingPopupHandle {
                gen,
                kind: PopupParentKind::LayerSurface,
                log,
            },
        );
        ctrl.on_configure(gen, None);

        // Identical menu state -> Noop
        assert_eq!(
            ctrl.update_menu(menu.clone(), (315, 330), 5, 5),
            PopupUpdatePlan::Noop
        );

        // Hover / keyboard focus move -> RedrawInPlace (zero reposition roundtrip)
        let mut focused = menu;
        let _ = focused.handle_key(ContextMenuKey::Down, &snap);
        assert_eq!(
            ctrl.update_menu(focused.clone(), (315, 330), 5, 5),
            PopupUpdatePlan::RedrawInPlace
        );

        // Legacy xdg_popup v2 (< v3) inline resize sets wait_for_configure = false
        let mut expanded = focused;
        expanded.toggle_section(ContextMenuSection::Expression, &snap);
        match ctrl.update_menu(expanded, (315, 330), 2, 2) {
            PopupUpdatePlan::RepositionAndResize {
                wait_for_configure, ..
            } => assert!(!wait_for_configure),
            other => panic!("expected RepositionAndResize, got {other:?}"),
        }

        // Click-through lock continues producing an empty wl_region
        let hit_mask = vec![LogicalRect::new(40, 60, 200, 180)];
        assert!(effective_input_region(&hit_mask, 315, 330, false, false, true).is_empty());
    }

    #[test]
    fn graceful_fallback_xdg_toplevel_popup_guards_require_mapped_parent_buffer_and_nonzero_grab_serial(
    ) {
        // Unconfigured or configured-but-not-yet-presented parent xdg_toplevel rejects popup attach
        assert!(!can_attach_popup_to_parent(true, false, false, false, true));
        assert!(!can_attach_popup_to_parent(true, true, false, false, true));
        // Hidden, click-through-locked, or missing xdg_shell rejects popup attach
        assert!(!can_attach_popup_to_parent(false, true, true, false, true));
        assert!(!can_attach_popup_to_parent(true, true, true, true, true));
        assert!(!can_attach_popup_to_parent(true, true, true, false, false));
        // Configured + presented parent allows popup attach cleanly
        assert!(can_attach_popup_to_parent(true, true, true, false, true));

        // LayerSurface promotes parent keyboard interactivity; XdgToplevel relies on popup.grab without racing xdg_activation
        assert!(should_promote_parent_keyboard_for_popup(
            PopupParentKind::LayerSurface
        ));
        assert!(!should_promote_parent_keyboard_for_popup(
            PopupParentKind::XdgToplevel
        ));

        // Non-zero press serial grabs cleanly; synthetic 0 serial or missing seat skips grab safely
        assert!(should_grab_popup_with_serial(true, 42));
        assert!(!should_grab_popup_with_serial(true, 0));
        assert!(!should_grab_popup_with_serial(false, 42));
    }

    #[test]
    fn reactive_configure_does_not_clear_awaiting_reposition_token_and_failed_positioner_unwedges_cleanly(
    ) {
        let log: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let mut ctrl: PopupSlotController<RecordingPopupHandle> = PopupSlotController::new();
        let snap = DaemonSnapshot::default();
        let mut renderer = TinySkia2dRenderer::new_headless_empty();
        let mut target = MockPopupPresentTarget::default();

        let main_menu = ContextMenuState::new(ContextMenuTarget::Main, &snap);
        let main_size = layout_context_menu(&main_menu).logical_size();
        let gen = ctrl.allocate_generation();
        ctrl.install_opened(
            gen,
            SurfaceId::Main,
            PopupParentKind::LayerSurface,
            (120.0, 140.0),
            main_size,
            main_menu,
            RecordingPopupHandle {
                gen,
                kind: PopupParentKind::LayerSurface,
                log,
            },
        );
        assert!(ctrl.on_configure(gen, None));
        {
            let slot = ctrl.active_mut().unwrap();
            assert!(coordinate_popup_present(
                &slot.menu,
                &mut slot.present,
                PresentSurfaceId(201),
                120,
                &mut renderer,
                &mut target,
            )
            .unwrap());
        }
        assert_eq!(target.commits, 1);

        // 1. Expand Breed accordion -> `awaiting_reposition_token = Some(1)`
        let mut expanded_breed = ctrl.active().unwrap().menu.clone();
        expanded_breed.toggle_section(ContextMenuSection::Breed, &snap);
        let expanded_size = layout_context_menu(&expanded_breed).logical_size();
        match ctrl.update_menu(expanded_breed, (315, 330), 5, 5) {
            PopupUpdatePlan::RepositionAndResize {
                token,
                wait_for_configure,
                ..
            } => {
                assert_eq!(token, 1);
                assert!(wait_for_configure);
            }
            other => panic!("expected RepositionAndResize, got {other:?}"),
        }
        assert_eq!(
            ctrl.active().unwrap().present.awaiting_reposition_token,
            Some(1)
        );

        // 2. Unrelated `ConfigureKind::Reactive` (`reposition_token == None`) arrives BEFORE
        //    `Reposition { token: 1 }` -> MUST NOT clear `awaiting_reposition_token` or commit early!
        assert!(ctrl.on_configure(gen, None));
        assert_eq!(
            ctrl.active().unwrap().present.awaiting_reposition_token,
            Some(1)
        );
        {
            let slot = ctrl.active_mut().unwrap();
            assert!(!coordinate_popup_present(
                &slot.menu,
                &mut slot.present,
                PresentSurfaceId(201),
                120,
                &mut renderer,
                &mut target,
            )
            .unwrap());
        }
        assert_eq!(target.commits, 1);

        // 3. Collapse Breed before token 1 arrives -> token 2 (`awaiting_reposition_token = Some(2)`).
        //    Stale `Reposition { token: 1 }` and another `Reactive` (`None`) stay gated until `Some(2)`!
        let mut collapsed = ctrl.active().unwrap().menu.clone();
        collapsed.toggle_section(ContextMenuSection::Breed, &snap);
        match ctrl.update_menu(collapsed, (315, 330), 5, 5) {
            PopupUpdatePlan::RepositionAndResize { token, .. } => assert_eq!(token, 2),
            other => panic!("expected RepositionAndResize token 2, got {other:?}"),
        }
        assert!(ctrl.on_configure(gen, Some(1)));
        assert_eq!(
            ctrl.active().unwrap().present.awaiting_reposition_token,
            Some(2)
        );
        assert!(ctrl.on_configure(gen, None));
        assert_eq!(
            ctrl.active().unwrap().present.awaiting_reposition_token,
            Some(2)
        );
        assert!(ctrl.on_configure(gen, Some(2)));
        assert_eq!(
            ctrl.active().unwrap().present.awaiting_reposition_token,
            None
        );
        {
            let slot = ctrl.active_mut().unwrap();
            assert!(coordinate_popup_present(
                &slot.menu,
                &mut slot.present,
                PresentSurfaceId(201),
                120,
                &mut renderer,
                &mut target,
            )
            .unwrap());
        }
        assert_eq!(target.commits, 2);
        assert_eq!(target.last_geometry, Some(main_size));

        // 4. If `XdgPositioner::new` fails after `update_menu`, `cancel_pending_reposition()`
        //    clears `awaiting_reposition_token` so presentation is never permanently wedged.
        let mut re_expanded = ctrl.active().unwrap().menu.clone();
        re_expanded.toggle_section(ContextMenuSection::Breed, &snap);
        match ctrl.update_menu(re_expanded, (315, 330), 5, 5) {
            PopupUpdatePlan::RepositionAndResize { token, .. } => assert_eq!(token, 3),
            other => panic!("expected RepositionAndResize token 3, got {other:?}"),
        }
        assert_eq!(
            ctrl.active().unwrap().present.awaiting_reposition_token,
            Some(3)
        );
        ctrl.cancel_pending_reposition();
        assert_eq!(
            ctrl.active().unwrap().present.awaiting_reposition_token,
            None
        );
        {
            let slot = ctrl.active_mut().unwrap();
            assert!(coordinate_popup_present(
                &slot.menu,
                &mut slot.present,
                PresentSurfaceId(201),
                120,
                &mut renderer,
                &mut target,
            )
            .unwrap());
        }
        assert_eq!(target.commits, 3);
        assert_eq!(target.last_geometry, Some(expanded_size));
    }
}
