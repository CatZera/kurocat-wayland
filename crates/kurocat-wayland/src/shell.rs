//! Native Wayland client shell (`smithay-client-toolkit` 0.19) supporting `Overlay Surface`
//! (`zwlr_layer_surface_v1`), automatic `Graceful Fallback` (`xdg_toplevel`),
//! `wp_fractional_scale_v1` + `wp_viewporter`, CPU `Analytic Hit-Mask` `wl_surface.set_input_region`,
//! auto-probed `Grab Coordinate Mode` 1:1 dragging, and native `zwp_text_input_v3` inline chat (ADR 0007).

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::SendError;
use std::time::{Duration, Instant};

use calloop::{
    channel::{self, Event as ChannelEvent},
    ping::{self, Ping},
    EventLoop, LoopHandle,
};
use kurocat_core::{
    normalize_display_id, ConnectedOutput, ContextMenuKey, ContextMenuState, GrabCoordinateMode,
    GuestDockMode, OverlayMode, PetState, ProfileSettings,
};
use kurocat_render::{
    layout_context_menu, HitZone, InlineChatCompose, LogicalRect, PetRenderer, PresentError,
    PresentGeometry, PresentSurfaceId, RenderScene, SurfacePresenter, DEFAULT_LOGICAL_HEIGHT,
    DEFAULT_LOGICAL_WIDTH,
};
use smithay_client_toolkit::{
    activation::{ActivationHandler, ActivationState, RequestDataExt},
    compositor::{CompositorHandler, CompositorState, Region},
    delegate_activation, delegate_compositor, delegate_keyboard, delegate_layer, delegate_output,
    delegate_pointer, delegate_registry, delegate_seat, delegate_shm, delegate_xdg_popup,
    delegate_xdg_shell, delegate_xdg_window,
    output::{OutputHandler, OutputState},
    reexports::{
        calloop_wayland_source::WaylandSource,
        protocols_wlr::foreign_toplevel::v1::client::{
            zwlr_foreign_toplevel_handle_v1::{self, ZwlrForeignToplevelHandleV1},
            zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
        },
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers},
        pointer::{
            PointerDataExt, PointerEvent, PointerEventKind, PointerHandler, BTN_LEFT, BTN_RIGHT,
        },
        Capability, SeatHandler, SeatState,
    },
    shell::{
        wlr_layer::{
            Anchor, KeyboardInteractivity, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
        xdg::{
            popup::{ConfigureKind, Popup, PopupConfigure, PopupHandler},
            window::{Window, WindowConfigure, WindowDecorations, WindowHandler},
            XdgPositioner, XdgShell, XdgSurface,
        },
        WaylandSurface,
    },
    shm::{
        slot::{Buffer, CreateBufferError, SlotPool},
        CreatePoolError, Shm, ShmHandler,
    },
};
use thiserror::Error;
use wayland_client::{
    backend::ObjectId,
    globals::{registry_queue_init, BindError, GlobalError},
    protocol::{
        wl_callback::{self, WlCallback},
        wl_keyboard::WlKeyboard,
        wl_output::{Transform, WlOutput},
        wl_pointer::WlPointer,
        wl_seat::WlSeat,
        wl_shm,
        wl_surface::WlSurface,
    },
    ConnectError, Connection, Dispatch, DispatchError, Proxy, QueueHandle,
};
use wayland_protocols::wp::{
    fractional_scale::v1::client::{
        wp_fractional_scale_manager_v1::{self, WpFractionalScaleManagerV1},
        wp_fractional_scale_v1::{self, WpFractionalScaleV1},
    },
    text_input::zv3::client::{
        zwp_text_input_manager_v3::{self, ZwpTextInputManagerV3},
        zwp_text_input_v3::{self, ChangeCause, ZwpTextInputV3},
    },
    viewporter::client::{
        wp_viewport::{self, WpViewport},
        wp_viewporter::{self, WpViewporter},
    },
};

use crate::foreign_toplevel::ForeignToplevelTracker;
use crate::geometry::{
    clamp_layer_margins, clamp_poll_timeout_for_drag_grace, default_bottom_right_logical,
    effective_input_region, fractional_physical_size, guest_dock_position, layer_for_pet,
    layers_for_visit_stack, scale_factor_from_120, scaled_logical_size, should_recover_origin,
    DragLeaveDecision, DragVelocityEstimator, LayerDragSession, SurfaceId, SurfaceLayer,
    DRAG_LEAVE_GRACE_DURATION, FRACTIONAL_SCALE_DENOMINATOR,
};
use crate::niri::CompositorAwarenessState;
use crate::output::{
    derive_output_logical_size_and_scale, should_rebind_layer_surface, OutputAffinityTracker,
    OutputBinding, TrackedOutput,
};
use crate::popup::{
    apply_popup_positioner_spec, can_attach_popup_to_parent, compute_popup_positioner_spec,
    coordinate_popup_present, should_grab_popup_with_serial,
    should_promote_parent_keyboard_for_popup, PopupParentKind, PopupSlotController,
    PopupUpdatePlan, WaylandPopupPresentTarget,
};
use crate::text_input::{InlineChatAction, InlineChatController, WaylandTextInput};

/// Default `(pad_x, pad_y)` bottom-right margin padding on initial / `(0, 0)` recovered placement.
pub const DEFAULT_BOTTOM_RIGHT_PADDING: (i32, i32) = (48, 64);

/// Initial `SlotPool` virtual SHM allocation (~6 MB, grows automatically on demand).
const INITIAL_SHM_POOL_BYTES: usize = 840 * 880 * 4 * 2;

/// Errors returned while connecting or driving `WaylandShell`.
#[derive(Debug, Error)]
pub enum WaylandError {
    #[error("failed to connect to Wayland display: {0}")]
    Connect(#[from] ConnectError),
    #[error("failed to initialize Wayland registry globals: {0}")]
    Global(#[from] GlobalError),
    #[error("missing required Wayland global: {0}")]
    Bind(#[from] BindError),
    #[error("failed to create Wayland wl_shm pool: {0}")]
    CreatePool(#[from] CreatePoolError),
    #[error("failed to allocate Wayland wl_shm buffer: {0}")]
    CreateBuffer(#[from] CreateBufferError),
    #[error("failed to present rendered surface frame: {0}")]
    Present(#[from] PresentError),
    #[error("Wayland protocol dispatch error: {0}")]
    Dispatch(#[from] DispatchError),
    #[error("calloop event loop error: {0}")]
    EventLoop(#[from] calloop::Error),
    #[error("failed to attach Wayland source to calloop: {0}")]
    InsertWaylandSource(String),
}

/// Startup configuration for `WaylandShell::connect`.
#[derive(Debug, Clone, PartialEq)]
pub struct WaylandShellConfig {
    /// Initial logical width of the `Main` surface.
    pub logical_width: u32,
    /// Initial logical height of the `Main` surface.
    pub logical_height: u32,
    /// Optional persisted logical `(x, y)` margins (`None` or `(0, 0)` recovers to bottom-right).
    pub initial_position: Option<(i32, i32)>,
    /// Optional `ProfileSettings::display_id` for `Output Affinity` (`None` = auto-follow focused output).
    pub display_id: Option<String>,
    /// Right and bottom logical padding used when placing at bottom-right by default.
    pub default_bottom_right_padding: (i32, i32),
    /// `ProfileSettings::always_on_top`.
    pub always_on_top: bool,
    /// `ProfileSettings::yield_on_fullscreen`.
    pub yield_on_fullscreen: bool,
    /// `ProfileSettings::click_through_locked`.
    pub click_through_locked: bool,
    /// Initial `RenderScene` rendered on `SurfaceId::Main`.
    pub initial_main_scene: RenderScene,
    /// Force `OverlayMode::GracefulFallback` (`xdg_toplevel`) even if `zwlr_layer_shell_v1` exists.
    pub force_xdg_fallback: bool,
}

impl Default for WaylandShellConfig {
    fn default() -> Self {
        Self {
            logical_width: DEFAULT_LOGICAL_WIDTH,
            logical_height: DEFAULT_LOGICAL_HEIGHT,
            initial_position: None,
            display_id: None,
            default_bottom_right_padding: DEFAULT_BOTTOM_RIGHT_PADDING,
            always_on_top: true,
            yield_on_fullscreen: false,
            click_through_locked: false,
            initial_main_scene: RenderScene::main(PetState::default()),
            force_xdg_fallback: false,
        }
    }
}

impl WaylandShellConfig {
    /// Build `WaylandShellConfig` directly from `ProfileSettings` and an initial `Main` scene.
    pub fn from_profile(settings: &ProfileSettings, initial_main_scene: RenderScene) -> Self {
        let (lw, lh) = scaled_logical_size(
            DEFAULT_LOGICAL_WIDTH,
            DEFAULT_LOGICAL_HEIGHT,
            settings.scale,
        );
        let initial_position = match (settings.x, settings.y) {
            (Some(x), Some(y)) if !should_recover_origin(x, y) => Some((x, y)),
            _ => None,
        };
        Self {
            logical_width: lw,
            logical_height: lh,
            initial_position,
            display_id: normalize_display_id(settings.display_id.as_deref()),
            default_bottom_right_padding: DEFAULT_BOTTOM_RIGHT_PADDING,
            always_on_top: settings.always_on_top,
            yield_on_fullscreen: settings.yield_on_fullscreen,
            click_through_locked: settings.click_through_locked,
            initial_main_scene,
            force_xdg_fallback: false,
        }
    }
}

/// Commands accepted by `WaylandShell` from `kurocat-app` (synchronously or across threads).
#[derive(Debug, Clone, PartialEq)]
pub enum ShellCommand {
    /// Replace a surface's `RenderScene` and mark dirty only if visually changed.
    UpdateScene {
        surface: SurfaceId,
        scene: Box<RenderScene>,
    },
    /// Dynamically attach (or update) the `VisitGuest` surface (`namespace = "kurocat-visit-guest"`).
    AttachGuest {
        scene: Box<RenderScene>,
        logical_size: Option<(u32, u32)>,
        position: Option<(i32, i32)>,
        dock_mode: GuestDockMode,
        visible: bool,
    },
    /// Detach and destroy the `VisitGuest` surface when visiting ends.
    DetachGuest,
    /// Show or hide an attached surface cleanly.
    SetSurfaceVisible { surface: SurfaceId, visible: bool },
    /// Explicitly set the `SurfaceLayer` of a surface (`OverlaySurface` mode).
    SetLayer {
        surface: SurfaceId,
        layer: SurfaceLayer,
    },
    /// Recompute and apply single/dual-cat `SurfaceLayer`s (and non-`Free` guest dock position).
    ApplyLayerPolicy {
        always_on_top: bool,
        yield_on_fullscreen: bool,
        dock_mode: Option<GuestDockMode>,
        main_priority_on_top: bool,
    },
    /// Update `Output Affinity` monitor binding (`None` = `Auto` follow focused output),
    /// remapping `Overlay Surface`s onto the resolved `wl_output` when changed.
    SetOutputAffinity { display_id: Option<String> },
    /// Move a surface to logical `(x, y)` margins (clamped to active output bounds).
    SetPosition { surface: SurfaceId, x: i32, y: i32 },
    /// Resize a surface's logical `(width, height)`.
    SetLogicalSize {
        surface: SurfaceId,
        width: u32,
        height: u32,
    },
    /// Lock or unlock 100% click-through across pet surfaces (`ProfileSettings::click_through_locked`).
    SetClickThroughLocked { locked: bool },
    /// Open or close native `zwp_text_input_v3` inline chat on `surface`.
    SetInlineChat { surface: SurfaceId, active: bool },
    /// Open (or replace) the single daemon-owned `xdg_popup` **Pet Context Menu** anchored at
    /// surface-local logical coordinates `(x, y)` on `surface` using pointer press `serial`.
    OpenContextMenu {
        surface: SurfaceId,
        x: f64,
        y: f64,
        serial: u32,
        menu: Box<ContextMenuState>,
    },
    /// Update the open **Pet Context Menu** (hover/focus/checkmarks or inline accordion resize).
    UpdateContextMenu { menu: Box<ContextMenuState> },
    /// Close and destroy the active `xdg_popup` **Pet Context Menu**, if any.
    CloseContextMenu,
    /// Force a redraw of `surface` on the next presentation pass.
    RequestRedraw { surface: SurfaceId },
    /// Request clean termination of the Wayland shell loop.
    Shutdown,
}

/// High-level events emitted by `WaylandShell` to `kurocat-app`.
#[derive(Debug, Clone, PartialEq)]
pub enum WaylandEvent {
    /// Emitted once on connect reporting `OverlaySurface` vs `GracefulFallback`.
    ModeDetected { mode: OverlayMode },
    /// Emitted when the compositor's `Grab Coordinate Mode` is classified.
    GrabCoordinateModeDetected { mode: GrabCoordinateMode },
    /// Active Wayland output logical dimensions became known or changed.
    OutputLogicalSizeChanged { width: u32, height: u32 },
    /// Connected `wl_output` list or active output hosting `Main` changed.
    OutputsChanged {
        outputs: Vec<ConnectedOutput>,
        active_output: Option<String>,
    },
    /// Normalized `zwlr_foreign_toplevel_management_v1` `Compositor Awareness` snapshot changed.
    ForeignToplevelAwarenessChanged { state: CompositorAwarenessState },
    /// Left-click (< 6px tap) on `surface`, classified via `PetRenderer::hit_test`.
    SurfaceClicked { surface: SurfaceId, zone: HitZone },
    /// Interactive button-1 drag crossed the 6px threshold on `surface`.
    SurfaceDragStarted { surface: SurfaceId },
    /// Live drag velocity `(vx, vy)` in logical pixels/sec while dragging `surface`.
    SurfaceDragged {
        surface: SurfaceId,
        vx: f32,
        vy: f32,
    },
    /// Interactive drag on `surface` finished or was cancelled.
    SurfaceDragEnded { surface: SurfaceId },
    /// Surface logical position changed (on drag release or automatic origin recovery).
    SurfaceMoved { surface: SurfaceId, x: i32, y: i32 },
    /// Pointer entered or moved inside `surface` in surface-local logical coordinates.
    PointerMoved {
        surface: SurfaceId,
        logical_x: f64,
        logical_y: f64,
    },
    /// Pointer left `surface`.
    PointerLeft { surface: SurfaceId },
    /// Right-click (`BTN_RIGHT` press) on `surface` requesting the in-daemon `xdg_popup`
    /// **Pet Context Menu** anchored at surface-local logical `(x, y)` with input `serial`.
    ContextMenuRequested {
        surface: SurfaceId,
        x: f64,
        y: f64,
        serial: u32,
    },
    /// Pointer entered or moved inside the active **Pet Context Menu** popup in popup-local logical coordinates.
    ContextMenuPointerMove { x: f64, y: f64 },
    /// Pointer left the active **Pet Context Menu** popup surface.
    ContextMenuPointerLeave,
    /// Pointer clicked (`BTN_LEFT` or `BTN_RIGHT` press+release) inside the active **Pet Context Menu** popup.
    ContextMenuPointerClick { x: f64, y: f64 },
    /// Keyboard navigation key (`Up`/`Down`/`Enter`/`Space`/`Escape`) while **Pet Context Menu** is open.
    ContextMenuKey { key: ContextMenuKey },
    /// Active **Pet Context Menu** `xdg_popup` was dismissed (outside click, compositor `Esc`, or surface close).
    ContextMenuDismissed,
    /// User submitted non-empty inline chat text via `Return`.
    InlineChatSubmitted { surface: SurfaceId, text: String },
    /// Inline chat closed or was cancelled (`Escape` / `SetInlineChat { active: false }`).
    InlineChatClosed { surface: SurfaceId },
    /// Non-fatal compositor closure of an `Overlay Surface` (`zwlr_layer_surface_v1.closed`)
    /// during output hotplug or DPMS sleep; automatically remapped when an active output returns.
    OverlaySurfaceClosed { surface: SurfaceId },
    /// User explicitly closed a `Graceful Fallback` window (`xdg_toplevel.close`).
    SurfaceClosed { surface: SurfaceId },
}

/// Thread-safe sender that queues `ShellCommand`s and immediately wakes `WaylandShell::step`.
#[derive(Debug, Clone)]
pub struct ShellCommandSender {
    tx: channel::Sender<ShellCommand>,
}

impl ShellCommandSender {
    /// Send a `ShellCommand` to `WaylandShell`, waking its `calloop` poll immediately.
    pub fn send(&self, command: ShellCommand) -> Result<(), SendError<ShellCommand>> {
        self.tx.send(command)
    }
}

/// Lightweight thread-safe waker that interrupts `WaylandShell::step` without sending a command.
#[derive(Debug, Clone)]
pub struct ShellWaker {
    ping: Ping,
}

impl ShellWaker {
    /// Wake any blocked `WaylandShell::step` call immediately.
    pub fn wake(&self) {
        self.ping.ping();
    }
}

/// Injects or clears `InlineChatCompose` inside a `RenderScene` without losing pet/guest fields.
pub(crate) fn sync_scene_inline_chat(
    scene: &mut RenderScene,
    inline_chat: Option<InlineChatCompose>,
) {
    match scene {
        RenderScene::Main(main) => main.inline_chat = inline_chat,
        RenderScene::Guest(guest) => guest.inline_chat = inline_chat,
    }
}

#[derive(Debug)]
struct CachedShmBuffer {
    buffer: Buffer,
    width: u32,
    height: u32,
}

#[derive(Debug)]
enum SurfaceRole {
    Layer(LayerSurface),
    Toplevel(Window),
}

impl SurfaceRole {
    #[inline]
    fn wl_surface(&self) -> &WlSurface {
        match self {
            Self::Layer(layer) => layer.wl_surface(),
            Self::Toplevel(window) => window.wl_surface(),
        }
    }
}

/// Per-surface double-buffered presentation state tracked by `WaylandShell` (ADR 0007).
#[derive(Debug)]
struct PresentTrackingState {
    present_id: PresentSurfaceId,
    configured: bool,
    has_presented_buffer: bool,
    frame_callback_pending: bool,
    commit_seq: u64,
    pending_frame_seq: Option<u64>,
    force_immediate_present: bool,
    needs_redraw: bool,
    applied_input_region: Option<Vec<LogicalRect>>,
}

impl PresentTrackingState {
    fn new(present_id: PresentSurfaceId) -> Self {
        Self {
            present_id,
            configured: false,
            has_presented_buffer: false,
            frame_callback_pending: false,
            commit_seq: 1,
            pending_frame_seq: None,
            force_immediate_present: true,
            needs_redraw: true,
            applied_input_region: None,
        }
    }
}

/// Internal seam combining pending `wl_surface` state staging with [`SurfacePresenter`] backing
/// so `WaylandShell`'s presentation pass is decoupled from buffer transport and testable headlessly.
trait WaylandSurfacePresentTarget: SurfacePresenter {
    fn stage_input_region(&mut self, rects: &[LogicalRect]) -> bool;
    fn stage_viewport_and_scale(&mut self, logical_w: u32, logical_h: u32);
    fn stage_window_geometry(&mut self, logical_w: u32, logical_h: u32);
    fn stage_frame_callback(&mut self);
}

struct SurfacePresentContext<'a> {
    scene: &'a RenderScene,
    visible: bool,
    logical_width: u32,
    logical_height: u32,
    scale_120: u32,
    is_dragging: bool,
    inline_chat_active: bool,
    click_through_locked: bool,
}

fn coordinate_surface_present(
    ctx: SurfacePresentContext<'_>,
    tracking: &mut PresentTrackingState,
    last_hit_mask: &mut Vec<LogicalRect>,
    renderer: &mut dyn PetRenderer,
    target: &mut dyn WaylandSurfacePresentTarget,
) -> Result<bool, PresentError> {
    if !ctx.visible
        || !tracking.configured
        || !tracking.needs_redraw
        || (tracking.frame_callback_pending && !tracking.force_immediate_present)
    {
        return Ok(false);
    }

    let logical_w = ctx.logical_width.max(1);
    let logical_h = ctx.logical_height.max(1);
    let (phys_w, phys_h) = fractional_physical_size(logical_w, logical_h, ctx.scale_120);
    let scale = scale_factor_from_120(ctx.scale_120);
    let geometry = PresentGeometry {
        surface_id: tracking.present_id,
        physical_width: phys_w,
        physical_height: phys_h,
        logical_width: logical_w as i32,
        logical_height: logical_h as i32,
        scale,
    };

    // 1. CPU Analytic Hit-Mask (< 10 µs, zero pixel readback) -> pending wl_surface.set_input_region
    let hit_mask = renderer.hit_mask(ctx.scene, geometry.logical_width, geometry.logical_height);
    let desired_region = effective_input_region(
        &hit_mask,
        logical_w,
        logical_h,
        ctx.is_dragging,
        ctx.inline_chat_active,
        ctx.click_through_locked,
    );
    if tracking.applied_input_region.as_deref() != Some(desired_region.as_slice())
        && target.stage_input_region(&desired_region)
    {
        tracking.applied_input_region = Some(desired_region);
    }
    *last_hit_mask = hit_mask;

    // 2. Pending fractional viewport destination, buffer scale, window geometry, and frame callback
    target.stage_viewport_and_scale(logical_w, logical_h);
    target.stage_window_geometry(logical_w, logical_h);

    tracking.commit_seq = tracking.commit_seq.saturating_add(1);
    if !tracking.frame_callback_pending {
        target.stage_frame_callback();
        tracking.frame_callback_pending = true;
        tracking.pending_frame_seq = Some(tracking.commit_seq);
    }

    // 3. Delegate backing buffer presentation + single atomic wl_surface.commit() to PetRenderer
    renderer.present_frame(ctx.scene, geometry, target)?;

    tracking.has_presented_buffer = true;
    tracking.needs_redraw = false;
    tracking.force_immediate_present = false;
    Ok(true)
}

fn reap_unmapped_surfaces<S, R: PetRenderer + ?Sized>(
    unmapped: &mut Vec<S>,
    renderer: &mut R,
    id_of: impl Fn(&S) -> PresentSurfaceId,
) {
    for surface in unmapped.drain(..) {
        let id = id_of(&surface);
        renderer.release_surface(id);
        drop(surface);
    }
}

fn present_shm_on_wl_surface(
    pool: &mut SlotPool,
    buffers: &mut Vec<CachedShmBuffer>,
    wl_surface: &WlSurface,
    physical_w: u32,
    physical_h: u32,
    fill_argb_le: &mut dyn FnMut(&mut [u8]),
) -> Result<(), PresentError> {
    buffers.retain(|b| b.width == physical_w && b.height == physical_h);

    if let Some(free_idx) = buffers
        .iter()
        .position(|b| pool.canvas(&b.buffer).is_some())
    {
        if let Some(canvas) = pool.canvas(&buffers[free_idx].buffer) {
            fill_argb_le(canvas);
        }
        let _ = buffers[free_idx].buffer.attach_to(wl_surface);
    } else {
        let stride = (physical_w as i32) * 4;
        let (buffer, canvas) = pool
            .create_buffer(
                physical_w as i32,
                physical_h as i32,
                stride,
                wl_shm::Format::Argb8888,
            )
            .map_err(PresentError::new)?;
        fill_argb_le(canvas);
        let _ = buffer.attach_to(wl_surface);
        buffers.push(CachedShmBuffer {
            buffer,
            width: physical_w,
            height: physical_h,
        });
    }

    if wl_surface.version() >= 4 {
        wl_surface.damage_buffer(0, 0, physical_w as i32, physical_h as i32);
    } else {
        wl_surface.damage(0, 0, i32::MAX, i32::MAX);
    }

    wl_surface.commit();
    Ok(())
}

struct ShmWaylandSurfaceAdapter<'a> {
    #[cfg(feature = "renderer-3d")]
    conn: &'a Connection,
    #[cfg(feature = "renderer-3d")]
    present_id: PresentSurfaceId,
    compositor: &'a CompositorState,
    qh: &'a QueueHandle<ShellState>,
    pool: &'a mut SlotPool,
    role: &'a SurfaceRole,
    viewport: Option<&'a WpViewport>,
    integer_scale: i32,
    buffers: &'a mut Vec<CachedShmBuffer>,
}

impl SurfacePresenter for ShmWaylandSurfaceAdapter<'_> {
    fn present_shm_argb8888(
        &mut self,
        physical_w: u32,
        physical_h: u32,
        fill_argb_le: &mut dyn FnMut(&mut [u8]),
    ) -> Result<(), PresentError> {
        let wl_surface = self.role.wl_surface().clone();
        present_shm_on_wl_surface(
            self.pool,
            self.buffers,
            &wl_surface,
            physical_w,
            physical_h,
            fill_argb_le,
        )
    }

    #[cfg(feature = "renderer-3d")]
    fn present_wayland_egl(
        &mut self,
        _physical_w: u32,
        _physical_h: u32,
        present_egl: &mut dyn FnMut(kurocat_render::WaylandEglHandles) -> Result<(), PresentError>,
    ) -> Result<(), PresentError> {
        // Release cached wl_shm buffers immediately when presenting via Wayland EGL (2D -> 3D).
        self.buffers.clear();

        let wl_display: *mut core::ffi::c_void = self.conn.backend().display_ptr().cast();
        let wl_surface: *mut core::ffi::c_void = self.role.wl_surface().id().as_ptr().cast();
        if wl_display.is_null() || wl_surface.is_null() {
            return Err(PresentError::message(
                "Wayland C display_ptr or wl_surface proxy pointer is null",
            ));
        }

        present_egl(kurocat_render::WaylandEglHandles {
            surface_id: self.present_id,
            wl_display,
            wl_surface,
        })
        // CRITICAL (ADR 0007): Do NOT call `wl_surface.commit()` here — `eglSwapBuffers`
        // inside `present_egl` executes the single atomic surface commit!
    }
}

impl WaylandSurfacePresentTarget for ShmWaylandSurfaceAdapter<'_> {
    fn stage_input_region(&mut self, rects: &[LogicalRect]) -> bool {
        let Ok(region) = Region::new(self.compositor) else {
            return false;
        };
        for rect in rects {
            region.add(rect.x, rect.y, rect.width, rect.height);
        }
        self.role
            .wl_surface()
            .set_input_region(Some(region.wl_region()));
        true
    }

    fn stage_viewport_and_scale(&mut self, logical_w: u32, logical_h: u32) {
        let wl_surface = self.role.wl_surface();
        if let Some(vp) = self.viewport {
            if wl_surface.version() >= 3 {
                wl_surface.set_buffer_scale(1);
            }
            vp.set_destination(logical_w as i32, logical_h as i32);
        } else if wl_surface.version() >= 3 {
            wl_surface.set_buffer_scale(self.integer_scale.max(1));
        }
    }

    fn stage_window_geometry(&mut self, logical_w: u32, logical_h: u32) {
        if let SurfaceRole::Toplevel(win) = self.role {
            win.set_window_geometry(0, 0, logical_w, logical_h);
        }
    }

    fn stage_frame_callback(&mut self) {
        let wl_surface = self.role.wl_surface();
        wl_surface.frame(self.qh, wl_surface.clone());
    }
}

/// Active Wayland protocol objects for a currently mapped surface.
#[derive(Debug)]
struct MappedSurface {
    role: SurfaceRole,
    output_binding: Option<OutputBinding>,
    viewport: Option<WpViewport>,
    fractional_scale: Option<WpFractionalScaleV1>,
    /// Preferred fractional scale numerator (`scale * 120`), if received from compositor.
    preferred_scale_120: Option<u32>,
    /// Integer `wl_output` buffer scale fallback (`>= 1`).
    integer_scale: i32,
    tracking: PresentTrackingState,
    buffers: Vec<CachedShmBuffer>,
}

impl MappedSurface {
    #[inline]
    fn wl_surface(&self) -> &WlSurface {
        self.role.wl_surface()
    }

    /// Active scale numerator (`scale * 120`), falling back to `integer_scale * 120`.
    #[inline]
    fn effective_scale_120(&self) -> u32 {
        if self.viewport.is_some() {
            if let Some(s120) = self.preferred_scale_120 {
                return s120.max(1);
            }
        }
        (self.integer_scale.max(1) as u32).saturating_mul(FRACTIONAL_SCALE_DENOMINATOR)
    }
}

impl Drop for MappedSurface {
    fn drop(&mut self) {
        // Destroy surface add-on objects BEFORE dropping SurfaceRole (which destroys role + wl_surface).
        if let Some(fs) = self.fractional_scale.take() {
            fs.destroy();
        }
        if let Some(vp) = self.viewport.take() {
            vp.destroy();
        }
        self.buffers.clear();
    }
}

/// Logical metadata and optional Wayland mapping for a managed surface (`Main` or `VisitGuest`).
#[derive(Debug)]
struct SurfaceEntry<M = MappedSurface> {
    scene: RenderScene,
    logical_width: u32,
    logical_height: u32,
    desired_position: (i32, i32),
    position: (i32, i32),
    needs_origin_recovery: bool,
    awaiting_first_enter_recovery: bool,
    needs_remap: bool,
    layer: SurfaceLayer,
    visible: bool,
    last_hit_mask: Vec<LogicalRect>,
    mapped: Option<M>,
}

#[derive(Debug, Clone, Copy)]
struct DragSyncData {
    surface: SurfaceId,
    seq: u64,
}

#[derive(Debug)]
struct ActiveDrag {
    surface: SurfaceId,
    seat: Option<WlSeat>,
    press_serial: u32,
    pending_ack_min_seq: Option<u64>,
    emitted_drag_start: bool,
    last_motion_at: Instant,
    vel_estimator: DragVelocityEstimator,
    session: LayerDragSession,
}

#[inline]
fn try_ack_drag_sequence(pending_ack_min_seq: &mut Option<u64>, ack_seq: u64) -> bool {
    if pending_ack_min_seq.is_some_and(|min_seq| ack_seq >= min_seq) {
        *pending_ack_min_seq = None;
        true
    } else {
        false
    }
}

fn resolve_main_position_for_output(
    main: &mut SurfaceEntry,
    output_size: (u32, u32),
    default_padding: (i32, i32),
    waiting_for_auto_enter: bool,
) -> ((i32, i32), bool) {
    let (mon_w, mon_h) = output_size;
    if main.needs_origin_recovery || (main.awaiting_first_enter_recovery && !waiting_for_auto_enter)
    {
        main.needs_origin_recovery = false;
        main.awaiting_first_enter_recovery = waiting_for_auto_enter;
        let recovered = default_bottom_right_logical(
            main.logical_width,
            main.logical_height,
            mon_w,
            mon_h,
            default_padding.0,
            default_padding.1,
        );
        main.desired_position = recovered;
        (recovered, true)
    } else {
        let clamped = clamp_layer_margins(
            f64::from(main.desired_position.0),
            f64::from(main.desired_position.1),
            f64::from(main.logical_width.max(1)),
            f64::from(main.logical_height.max(1)),
            f64::from(mon_w),
            f64::from(mon_h),
        );
        (clamped, false)
    }
}

fn record_layer_surface_closed<M>(
    id: SurfaceId,
    main: &mut SurfaceEntry<M>,
    guest: &mut Option<SurfaceEntry<M>>,
    events: &mut VecDeque<WaylandEvent>,
) {
    let entry = match id {
        SurfaceId::Main => Some(main),
        SurfaceId::VisitGuest => guest.as_mut(),
    };
    if let Some(entry) = entry {
        entry.mapped = None;
        if entry.visible {
            entry.needs_remap = true;
        }
    }
    events.push_back(WaylandEvent::OverlaySurfaceClosed { surface: id });
}

fn record_pointer_hover_on(
    hovered_surface: &mut Option<SurfaceId>,
    surface_id: SurfaceId,
    logical_pos: (f64, f64),
    events: &mut VecDeque<WaylandEvent>,
) {
    if let Some(prev) = hovered_surface.replace(surface_id) {
        if prev != surface_id {
            events.push_back(WaylandEvent::PointerLeft { surface: prev });
        }
    }
    events.push_back(WaylandEvent::PointerMoved {
        surface: surface_id,
        logical_x: logical_pos.0,
        logical_y: logical_pos.1,
    });
}

fn clear_pointer_hover_if_matches(
    hovered_surface: &mut Option<SurfaceId>,
    surface_id: SurfaceId,
    events: &mut VecDeque<WaylandEvent>,
) -> bool {
    if *hovered_surface == Some(surface_id) {
        *hovered_surface = None;
        events.push_back(WaylandEvent::PointerLeft {
            surface: surface_id,
        });
        true
    } else {
        false
    }
}

fn unmap_surface_slot<M>(
    id: SurfaceId,
    main: &mut SurfaceEntry<M>,
    guest: &mut Option<SurfaceEntry<M>>,
    unmapped_surfaces: &mut Vec<M>,
    hovered_surface: &mut Option<SurfaceId>,
    active_drag: &mut Option<ActiveDrag>,
    events: &mut VecDeque<WaylandEvent>,
) {
    if active_drag.as_ref().is_some_and(|d| d.surface == id) {
        if let Some(drag) = active_drag.take() {
            if drag.emitted_drag_start {
                events.push_back(WaylandEvent::SurfaceDragEnded { surface: id });
            }
        }
    }
    clear_pointer_hover_if_matches(hovered_surface, id, events);
    let entry = match id {
        SurfaceId::Main => Some(main),
        SurfaceId::VisitGuest => guest.as_mut(),
    };
    if let Some(mapped) = entry.and_then(|e| e.mapped.take()) {
        unmapped_surfaces.push(mapped);
    }
}

#[allow(clippy::too_many_arguments)]
fn shutdown_surface_slots<M, R: PetRenderer + ?Sized>(
    main: &mut SurfaceEntry<M>,
    guest: &mut Option<SurfaceEntry<M>>,
    unmapped_surfaces: &mut Vec<M>,
    hovered_surface: &mut Option<SurfaceId>,
    active_drag: &mut Option<ActiveDrag>,
    events: &mut VecDeque<WaylandEvent>,
    renderer: &mut R,
    id_of: impl Fn(&M) -> PresentSurfaceId,
    flush: impl FnOnce(),
) {
    unmap_surface_slot(
        SurfaceId::VisitGuest,
        main,
        guest,
        unmapped_surfaces,
        hovered_surface,
        active_drag,
        events,
    );
    unmap_surface_slot(
        SurfaceId::Main,
        main,
        guest,
        unmapped_surfaces,
        hovered_surface,
        active_drag,
        events,
    );
    reap_unmapped_surfaces(unmapped_surfaces, renderer, id_of);
    flush();
}

/// Release per-surface renderer backing (`EGLSurface`/`wl_egl_window` or cached SHM buffers)
/// across all queued unmapped and currently mapped surfaces WITHOUT unmapping the Wayland windows,
/// marking live mapped surfaces dirty for immediate re-presentation after a `2D <-> 3D` backend switch.
fn release_all_surface_slots<M, R: PetRenderer + ?Sized>(
    main: &mut SurfaceEntry<M>,
    guest: &mut Option<SurfaceEntry<M>>,
    unmapped_surfaces: &mut Vec<M>,
    renderer: &mut R,
    id_of: impl Fn(&M) -> PresentSurfaceId,
    mut reset_mapped_for_rebind: impl FnMut(&mut M),
) {
    reap_unmapped_surfaces(unmapped_surfaces, renderer, &id_of);
    if let Some(guest_entry) = guest.as_mut() {
        if let Some(mapped) = guest_entry.mapped.as_mut() {
            let id = id_of(mapped);
            renderer.release_surface(id);
            reset_mapped_for_rebind(mapped);
        }
    }
    if let Some(mapped) = main.mapped.as_mut() {
        let id = id_of(mapped);
        renderer.release_surface(id);
        reset_mapped_for_rebind(mapped);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GuestMapAction {
    Map,
    Unmap,
    StayUnmapped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct GuestAttachOutcome {
    scene_changed: bool,
    resize_to: Option<(u32, u32)>,
    update_position: bool,
    map_action: GuestMapAction,
}

fn upsert_guest_entry<M>(
    guest: &mut Option<SurfaceEntry<M>>,
    scene: RenderScene,
    logical_size: (u32, u32),
    clamped_pos: (i32, i32),
    guest_layer: SurfaceLayer,
    visible: bool,
) -> GuestAttachOutcome {
    let (gw, gh) = logical_size;
    if let Some(existing) = guest {
        let size_changed = existing.logical_width != gw || existing.logical_height != gh;
        let scene_changed = existing.scene != scene;
        if scene_changed {
            existing.scene = scene;
        }
        existing.visible = visible;
        if !visible {
            existing.needs_remap = false;
        }
        let map_action = if visible {
            GuestMapAction::Map
        } else if existing.mapped.is_some() {
            GuestMapAction::Unmap
        } else {
            GuestMapAction::StayUnmapped
        };
        GuestAttachOutcome {
            scene_changed,
            resize_to: size_changed.then_some((gw, gh)),
            update_position: true,
            map_action,
        }
    } else {
        *guest = Some(SurfaceEntry {
            scene,
            logical_width: gw,
            logical_height: gh,
            desired_position: clamped_pos,
            position: clamped_pos,
            needs_origin_recovery: false,
            awaiting_first_enter_recovery: false,
            needs_remap: visible,
            layer: guest_layer,
            visible,
            last_hit_mask: Vec::new(),
            mapped: None,
        });
        GuestAttachOutcome {
            scene_changed: false,
            resize_to: None,
            update_position: false,
            map_action: if visible {
                GuestMapAction::Map
            } else {
                GuestMapAction::StayUnmapped
            },
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct PopupScaleTag {
    generation: u64,
}

#[derive(Debug)]
struct MappedPopup {
    popup: Popup,
    present_id: PresentSurfaceId,
    viewport: Option<WpViewport>,
    fractional_scale: Option<WpFractionalScaleV1>,
    preferred_scale_120: Option<u32>,
    integer_scale: i32,
    applied_input_size: Option<(u32, u32)>,
    buffers: Vec<CachedShmBuffer>,
}

impl MappedPopup {
    #[inline]
    fn wl_surface(&self) -> &WlSurface {
        self.popup.wl_surface()
    }

    #[inline]
    fn effective_scale_120(&self) -> u32 {
        if self.viewport.is_some() {
            if let Some(s120) = self.preferred_scale_120 {
                return s120.max(1);
            }
        }
        (self.integer_scale.max(1) as u32).saturating_mul(FRACTIONAL_SCALE_DENOMINATOR)
    }
}

impl Drop for MappedPopup {
    fn drop(&mut self) {
        if let Some(fs) = self.fractional_scale.take() {
            fs.destroy();
        }
        if let Some(vp) = self.viewport.take() {
            vp.destroy();
        }
        self.buffers.clear();
    }
}

struct ShmPopupSurfaceAdapter<'a> {
    compositor: &'a CompositorState,
    qh: &'a QueueHandle<ShellState>,
    pool: &'a mut SlotPool,
    mapped: &'a mut MappedPopup,
}

impl SurfacePresenter for ShmPopupSurfaceAdapter<'_> {
    fn present_shm_argb8888(
        &mut self,
        physical_w: u32,
        physical_h: u32,
        fill_argb_le: &mut dyn FnMut(&mut [u8]),
    ) -> Result<(), PresentError> {
        let wl_surface = self.mapped.wl_surface().clone();
        present_shm_on_wl_surface(
            self.pool,
            &mut self.mapped.buffers,
            &wl_surface,
            physical_w,
            physical_h,
            fill_argb_le,
        )
    }
}

impl WaylandPopupPresentTarget for ShmPopupSurfaceAdapter<'_> {
    fn stage_full_input_region(&mut self, logical_w: u32, logical_h: u32) {
        if self.mapped.applied_input_size == Some((logical_w, logical_h)) {
            return;
        }
        if let Ok(region) = Region::new(self.compositor) {
            region.add(0, 0, logical_w as i32, logical_h as i32);
            self.mapped
                .wl_surface()
                .set_input_region(Some(region.wl_region()));
            self.mapped.applied_input_size = Some((logical_w, logical_h));
        }
    }

    fn stage_viewport_and_scale(&mut self, logical_w: u32, logical_h: u32) {
        let wl_surface = self.mapped.wl_surface();
        if let Some(vp) = &self.mapped.viewport {
            if wl_surface.version() >= 3 {
                wl_surface.set_buffer_scale(1);
            }
            vp.set_destination(logical_w as i32, logical_h as i32);
        } else if wl_surface.version() >= 3 {
            wl_surface.set_buffer_scale(self.mapped.integer_scale.max(1));
        }
    }

    fn stage_popup_window_geometry(&mut self, logical_w: u32, logical_h: u32) {
        self.mapped.popup.xdg_surface().set_window_geometry(
            0,
            0,
            logical_w as i32,
            logical_h as i32,
        );
    }

    fn stage_frame_callback(&mut self) {
        let wl_surface = self.mapped.wl_surface().clone();
        wl_surface.frame(self.qh, wl_surface.clone());
    }
}

#[derive(Debug, Clone, Copy)]
struct PendingTap {
    surface: SurfaceId,
    logical_x: f64,
    logical_y: f64,
}

/// Pure tracker recording the most recent user input `(seat, serial, surface)` observed on any
/// client Wayland surface so `xdg_activation_v1` token requests pass strict focus-stealing checks
/// on compositors such as GNOME Mutter and KDE KWin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentInputSerialTracker<Seat = WlSeat, Surface = WlSurface> {
    latest: Option<(Seat, u32, Option<Surface>)>,
}

impl<Seat, Surface> Default for RecentInputSerialTracker<Seat, Surface> {
    fn default() -> Self {
        Self::new()
    }
}

impl<Seat, Surface> RecentInputSerialTracker<Seat, Surface> {
    pub const fn new() -> Self {
        Self { latest: None }
    }

    /// Record a non-zero input serial from a pointer button press/release or keyboard key press.
    pub fn record(&mut self, seat: Seat, serial: u32, surface: Option<Surface>) {
        if serial != 0 {
            self.latest = Some((seat, serial, surface));
        }
    }

    /// Inspect the most recently recorded `(seat, serial, surface)`.
    pub fn latest(&self) -> Option<(&Seat, u32, Option<&Surface>)> {
        self.latest
            .as_ref()
            .map(|(seat, serial, surf)| (seat, *serial, surf.as_ref()))
    }
}

impl<Seat: PartialEq, Surface> RecentInputSerialTracker<Seat, Surface> {
    /// Purge cached input serial if its originating `wl_seat` was removed from the registry.
    pub fn clear_for_seat(&mut self, removed_seat: &Seat) {
        if self
            .latest
            .as_ref()
            .is_some_and(|(seat, _, _)| seat == removed_seat)
        {
            self.latest = None;
        }
    }
}

/// Pure, headless-testable `xdg_activation_v1` token request parameters separating the live
/// requesting surface (`token.set_surface`) from the target surface (`xdg_activation_v1.activate`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivationRequestSpec<Seat = WlSeat, Surface = WlSurface> {
    pub app_id: Option<String>,
    pub seat_and_serial: Option<(Seat, u32)>,
    pub requesting_surface: Option<Surface>,
    pub target_surface: Surface,
}

impl RequestDataExt for ActivationRequestSpec<WlSeat, WlSurface> {
    fn app_id(&self) -> Option<&str> {
        self.app_id.as_deref()
    }

    fn seat_and_serial(&self) -> Option<(&WlSeat, u32)> {
        self.seat_and_serial
            .as_ref()
            .map(|(seat, serial)| (seat, *serial))
    }

    fn surface(&self) -> Option<&WlSurface> {
        self.requesting_surface.as_ref()
    }
}

/// Build an [`ActivationRequestSpec`] forwarding the most recent valid `(wl_seat, serial)` and
/// live requesting `wl_surface` (falling back to `target_surface` if the prior input surface was
/// closed, and `seat_and_serial: None` only when no recent user input serial exists).
pub fn build_xdg_activation_request<Seat, Surface, F>(
    app_id: &str,
    target_surface: Surface,
    recent_input: &RecentInputSerialTracker<Seat, Surface>,
    mut is_live_surface: F,
) -> ActivationRequestSpec<Seat, Surface>
where
    Seat: Clone,
    Surface: Clone,
    F: FnMut(&Surface) -> bool,
{
    let (seat_and_serial, requesting_surface) = match recent_input.latest() {
        Some((seat, serial, maybe_src)) => {
            let src = maybe_src
                .filter(|s| is_live_surface(s))
                .cloned()
                .unwrap_or_else(|| target_surface.clone());
            (Some((seat.clone(), serial)), Some(src))
        }
        None => (None, Some(target_surface.clone())),
    };

    let clean_app_id = app_id.trim();
    ActivationRequestSpec {
        app_id: (!clean_app_id.is_empty()).then(|| clean_app_id.to_string()),
        seat_and_serial,
        requesting_surface,
        target_surface,
    }
}

/// Intent when adjusting a pet surface's Wayland keyboard focus / interactivity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyboardFocusIntent {
    /// Disable keyboard interactivity (`KeyboardInteractivity::None` on `LayerSurface`).
    Disable,
    /// Promote a `LayerSurface` parent to `KeyboardInteractivity::OnDemand` for a child `xdg_popup`
    /// WITHOUT requesting `xdg_activation_v1` (so async activation never races `xdg_popup.grab`).
    PromoteParentForPopup,
    /// Enable keyboard interactivity for inline chat (`KeyboardInteractivity::OnDemand` on
    /// `LayerSurface`, PLUS an `xdg_activation_v1` token request with recent `(seat, serial)` on
    /// BOTH `LayerSurface` and `XdgToplevel` so KDE Plasma 6 / KWin and GNOME Mutter grant focus).
    InlineChat,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct KeyboardFocusPlan<Seat, Surface> {
    layer_interactivity: Option<KeyboardInteractivity>,
    activation_request: Option<ActivationRequestSpec<Seat, Surface>>,
}

fn plan_surface_keyboard_focus<Seat, Surface, F>(
    surface_kind: PopupParentKind,
    intent: KeyboardFocusIntent,
    app_id: &str,
    target_surface: Surface,
    recent_input: &RecentInputSerialTracker<Seat, Surface>,
    is_live_surface: F,
) -> KeyboardFocusPlan<Seat, Surface>
where
    Seat: Clone,
    Surface: Clone,
    F: FnMut(&Surface) -> bool,
{
    let layer_interactivity = match (surface_kind, intent) {
        (PopupParentKind::LayerSurface, KeyboardFocusIntent::Disable) => {
            Some(KeyboardInteractivity::None)
        }
        (
            PopupParentKind::LayerSurface,
            KeyboardFocusIntent::PromoteParentForPopup | KeyboardFocusIntent::InlineChat,
        ) => Some(KeyboardInteractivity::OnDemand),
        (PopupParentKind::XdgToplevel, _) => None,
    };

    let activation_request = match intent {
        KeyboardFocusIntent::InlineChat => Some(build_xdg_activation_request(
            app_id,
            target_surface,
            recent_input,
            is_live_surface,
        )),
        KeyboardFocusIntent::Disable | KeyboardFocusIntent::PromoteParentForPopup => None,
    };

    KeyboardFocusPlan {
        layer_interactivity,
        activation_request,
    }
}

struct ShellState {
    conn: Connection,
    qh: QueueHandle<Self>,
    loop_handle: LoopHandle<'static, Self>,

    registry_state: RegistryState,
    compositor: CompositorState,
    output_state: OutputState,
    seat_state: SeatState,
    shm: Shm,
    pool: SlotPool,

    layer_shell: Option<LayerShell>,
    xdg_shell: Option<XdgShell>,
    xdg_activation: Option<ActivationState>,
    viewporter: Option<WpViewporter>,
    fractional_scale_manager: Option<WpFractionalScaleManagerV1>,
    foreign_toplevel_manager: Option<ZwlrForeignToplevelManagerV1>,
    foreign_toplevel_handles: HashMap<ObjectId, ZwlrForeignToplevelHandleV1>,
    foreign_toplevel: ForeignToplevelTracker<ObjectId, ObjectId>,
    last_emitted_foreign_toplevel: CompositorAwarenessState,
    text_input: WaylandTextInput,

    keyboard: Option<WlKeyboard>,
    keyboard_seat: Option<WlSeat>,
    keyboard_focus_surface: Option<SurfaceId>,
    popup_keyboard_focused: bool,
    modifiers: Modifiers,
    pointer: Option<WlPointer>,
    pointer_seat: Option<WlSeat>,
    last_pointer_seat: Option<WlSeat>,
    recent_input_serial: RecentInputSerialTracker<WlSeat, WlSurface>,
    hovered_surface: Option<SurfaceId>,

    overlay_mode: OverlayMode,
    grab_coordinate_mode: GrabCoordinateMode,
    output_affinity: OutputAffinityTracker,
    last_emitted_outputs: Option<(Vec<ConnectedOutput>, Option<String>)>,
    output_logical_size: Option<(u32, u32)>,
    default_bottom_right_padding: (i32, i32),
    always_on_top: bool,
    yield_on_fullscreen: bool,
    click_through_locked: bool,
    guest_dock_mode: GuestDockMode,
    main_priority_on_top: bool,

    main: SurfaceEntry,
    guest: Option<SurfaceEntry>,
    next_present_surface_id: u64,
    unmapped_surfaces: Vec<MappedSurface>,

    active_drag: Option<ActiveDrag>,
    inline_chat: InlineChatController,
    popup_controller: PopupSlotController<MappedPopup>,

    pending_taps: VecDeque<PendingTap>,
    events: VecDeque<WaylandEvent>,
    should_exit: bool,
}

impl ShellState {
    fn entry(&self, id: SurfaceId) -> Option<&SurfaceEntry> {
        match id {
            SurfaceId::Main => Some(&self.main),
            SurfaceId::VisitGuest => self.guest.as_ref(),
        }
    }

    fn entry_mut(&mut self, id: SurfaceId) -> Option<&mut SurfaceEntry> {
        match id {
            SurfaceId::Main => Some(&mut self.main),
            SurfaceId::VisitGuest => self.guest.as_mut(),
        }
    }

    fn surface_id_for_wl(&self, surface: &WlSurface) -> Option<SurfaceId> {
        if self
            .main
            .mapped
            .as_ref()
            .is_some_and(|m| m.wl_surface() == surface)
        {
            return Some(SurfaceId::Main);
        }
        if self
            .guest
            .as_ref()
            .and_then(|g| g.mapped.as_ref())
            .is_some_and(|m| m.wl_surface() == surface)
        {
            return Some(SurfaceId::VisitGuest);
        }
        None
    }

    fn surface_id_for_layer(&self, layer: &LayerSurface) -> Option<SurfaceId> {
        self.surface_id_for_wl(layer.wl_surface())
    }

    fn surface_id_for_window(&self, window: &Window) -> Option<SurfaceId> {
        self.surface_id_for_wl(window.wl_surface())
    }

    #[inline]
    fn is_active_popup_wl_surface(&self, surface: &WlSurface) -> bool {
        self.popup_controller
            .active()
            .is_some_and(|slot| slot.handle.wl_surface() == surface)
    }

    #[inline]
    fn popup_generation_for(&self, popup: &Popup) -> Option<u64> {
        self.popup_controller
            .active()
            .and_then(|slot| (&slot.handle.popup == popup).then_some(slot.generation))
    }

    #[inline]
    fn is_live_client_wl_surface(&self, surface: &WlSurface) -> bool {
        self.surface_id_for_wl(surface).is_some() || self.is_active_popup_wl_surface(surface)
    }

    fn emit_foreign_toplevel_if_changed(&mut self) {
        let next = self.foreign_toplevel.project_state();
        if self.last_emitted_foreign_toplevel != next {
            self.last_emitted_foreign_toplevel = next.clone();
            self.events
                .push_back(WaylandEvent::ForeignToplevelAwarenessChanged { state: next });
        }
    }

    fn restore_parent_keyboard_after_popup(&mut self, parent_id: SurfaceId) {
        if !self.inline_chat.is_active_on(parent_id) {
            self.set_surface_keyboard_interactivity(parent_id, KeyboardFocusIntent::Disable);
            if let Some(mapped) = self.entry(parent_id).and_then(|e| e.mapped.as_ref()) {
                if matches!(mapped.role, SurfaceRole::Layer(_)) && mapped.tracking.configured {
                    mapped.wl_surface().commit();
                }
            }
        }
    }

    fn close_active_popup(&mut self, emit_dismissed: bool) {
        if let Some(slot) = self.popup_controller.take_active() {
            let parent_id = slot.parent_surface;
            self.popup_keyboard_focused = false;
            drop(slot);
            self.restore_parent_keyboard_after_popup(parent_id);
            if emit_dismissed {
                self.events.push_back(WaylandEvent::ContextMenuDismissed);
            }
        }
    }

    fn dismiss_popup_by_generation(&mut self, generation: u64, emit_dismissed: bool) {
        if let Some(slot) = self.popup_controller.on_done(generation) {
            let parent_id = slot.parent_surface;
            self.popup_keyboard_focused = false;
            drop(slot);
            self.restore_parent_keyboard_after_popup(parent_id);
            if emit_dismissed {
                self.events.push_back(WaylandEvent::ContextMenuDismissed);
            }
        }
    }

    fn open_context_menu(
        &mut self,
        parent_id: SurfaceId,
        x: f64,
        y: f64,
        serial: u32,
        menu: ContextMenuState,
    ) {
        // Enforce single-popup invariant: tear down any existing popup before creating a new one.
        self.close_active_popup(false);

        // Automatically dismiss any active unsubmitted inline chat cleanly.
        if let Some(chat_surface) = self.inline_chat.active_surface() {
            self.set_inline_chat(chat_surface, false, true);
        }

        if self.click_through_locked || self.xdg_shell.is_none() {
            return;
        }

        let Some((parent_size, parent_pref_scale_120, parent_int_scale, parent_kind)) =
            self.entry(parent_id).and_then(|entry| {
                let mapped = entry.mapped.as_ref()?;
                if !can_attach_popup_to_parent(
                    entry.visible,
                    mapped.tracking.configured,
                    mapped.tracking.has_presented_buffer,
                    self.click_through_locked,
                    self.xdg_shell.is_some(),
                ) {
                    return None;
                }
                let kind = match &mapped.role {
                    SurfaceRole::Layer(_) => PopupParentKind::LayerSurface,
                    SurfaceRole::Toplevel(_) => PopupParentKind::XdgToplevel,
                };
                Some((
                    (entry.logical_width.max(1), entry.logical_height.max(1)),
                    mapped.preferred_scale_120,
                    mapped.integer_scale,
                    kind,
                ))
            })
        else {
            return;
        };

        let popup_size = layout_context_menu(&menu).logical_size();
        let Some(positioner) = self.xdg_shell.as_ref().and_then(|xdg_shell| {
            let wm_base_ver = xdg_shell.xdg_wm_base().version();
            let spec = compute_popup_positioner_spec(x, y, parent_size, popup_size, wm_base_ver);
            let positioner = XdgPositioner::new(xdg_shell).ok()?;
            apply_popup_positioner_spec(&positioner, &spec);
            Some(positioner)
        }) else {
            return;
        };

        // Promote parent keyboard interactivity ONLY for LayerSurface so child xdg_popup receives
        // arrow/Enter/Esc keys without requesting xdg_activation_v1; on XdgToplevel (GracefulFallback),
        // xdg_popup.grab already grants focus and xdg_activation could cancel the popup grab.
        if should_promote_parent_keyboard_for_popup(parent_kind) {
            self.set_surface_keyboard_interactivity(
                parent_id,
                KeyboardFocusIntent::PromoteParentForPopup,
            );
            if let Some(mapped) = self.entry(parent_id).and_then(|e| e.mapped.as_ref()) {
                if matches!(mapped.role, SurfaceRole::Layer(_)) && mapped.tracking.configured {
                    mapped.wl_surface().commit();
                }
            }
        }

        let generation = self.popup_controller.allocate_generation();
        let present_id = PresentSurfaceId(self.next_present_surface_id);
        self.next_present_surface_id = self.next_present_surface_id.saturating_add(1);

        let wl_surface = self.compositor.create_surface(&self.qh);
        let raw_wl_surface = wl_surface.clone();
        let viewport = self
            .viewporter
            .as_ref()
            .map(|vp| vp.get_viewport(&wl_surface, &self.qh, ()));
        let fractional_scale = self.fractional_scale_manager.as_ref().map(|mgr| {
            mgr.get_fractional_scale(&wl_surface, &self.qh, PopupScaleTag { generation })
        });

        let grab_seat = self
            .last_pointer_seat
            .clone()
            .or_else(|| self.pointer_seat.clone())
            .or_else(|| self.keyboard_seat.clone())
            .or_else(|| self.seat_state.seats().next());

        let attached = (|| -> Option<(Popup, PopupParentKind)> {
            let xdg_shell = self.xdg_shell.as_ref()?;
            let parent_entry = match parent_id {
                SurfaceId::Main => Some(&self.main),
                SurfaceId::VisitGuest => self.guest.as_ref(),
            }?;
            let parent_mapped = parent_entry.mapped.as_ref()?;

            match &parent_mapped.role {
                SurfaceRole::Layer(layer_surface) => {
                    let popup =
                        Popup::from_surface(None, &positioner, &self.qh, wl_surface, xdg_shell)
                            .ok()?;
                    layer_surface.get_popup(popup.xdg_popup());
                    Some((popup, PopupParentKind::LayerSurface))
                }
                SurfaceRole::Toplevel(window) => {
                    let popup = Popup::from_surface(
                        Some(window.xdg_surface()),
                        &positioner,
                        &self.qh,
                        wl_surface,
                        xdg_shell,
                    )
                    .ok()?;
                    Some((popup, PopupParentKind::XdgToplevel))
                }
            }
        })();

        let Some((popup, parent_kind)) = attached else {
            if let Some(fs) = fractional_scale {
                fs.destroy();
            }
            if let Some(vp) = viewport {
                vp.destroy();
            }
            if wayland_client::Proxy::is_alive(&raw_wl_surface) {
                raw_wl_surface.destroy();
            }
            self.restore_parent_keyboard_after_popup(parent_id);
            return;
        };

        if should_grab_popup_with_serial(grab_seat.is_some(), serial) {
            if let Some(seat) = grab_seat.as_ref() {
                popup.xdg_popup().grab(seat, serial);
            }
        }
        popup.wl_surface().commit();

        let _ = self.popup_controller.install_opened(
            generation,
            parent_id,
            parent_kind,
            (x, y),
            popup_size,
            menu,
            MappedPopup {
                popup,
                present_id,
                viewport,
                fractional_scale,
                preferred_scale_120: parent_pref_scale_120,
                integer_scale: parent_int_scale,
                applied_input_size: None,
                buffers: Vec::with_capacity(2),
            },
        );
    }

    fn update_context_menu(&mut self, menu: ContextMenuState) {
        let Some(parent_id) = self.popup_controller.parent_surface() else {
            return;
        };
        let Some(parent_size) = self
            .entry(parent_id)
            .map(|e| (e.logical_width.max(1), e.logical_height.max(1)))
        else {
            return;
        };
        let wm_base_ver = self
            .xdg_shell
            .as_ref()
            .map_or(1, |x| x.xdg_wm_base().version());
        let popup_ver = self
            .popup_controller
            .active()
            .map_or(1, |s| s.handle.popup.xdg_popup().version());

        let plan = self
            .popup_controller
            .update_menu(menu, parent_size, wm_base_ver, popup_ver);
        if let PopupUpdatePlan::RepositionAndResize {
            spec,
            token,
            wait_for_configure: true,
        } = plan
        {
            let mut repositioned = false;
            if let (Some(xdg_shell), Some(slot)) =
                (self.xdg_shell.as_ref(), self.popup_controller.active())
            {
                if let Ok(positioner) = XdgPositioner::new(xdg_shell) {
                    apply_popup_positioner_spec(&positioner, &spec);
                    slot.handle.popup.reposition(&positioner, token);
                    repositioned = true;
                }
            }
            if !repositioned {
                self.popup_controller.cancel_pending_reposition();
            }
        }
    }

    fn present_context_menu_popup(
        &mut self,
        renderer: &mut dyn PetRenderer,
    ) -> Result<(), WaylandError> {
        let Some(slot) = self.popup_controller.active_mut() else {
            return Ok(());
        };
        let qh = self.qh.clone();
        let compositor = &self.compositor;
        let pool = &mut self.pool;
        let present_id = slot.handle.present_id;
        let scale_120 = slot.handle.effective_scale_120();

        let mut adapter = ShmPopupSurfaceAdapter {
            compositor,
            qh: &qh,
            pool,
            mapped: &mut slot.handle,
        };

        coordinate_popup_present(
            &slot.menu,
            &mut slot.present,
            present_id,
            scale_120,
            renderer,
            &mut adapter,
        )?;
        Ok(())
    }

    fn is_dragging_surface(&self, id: SurfaceId) -> bool {
        self.active_drag.as_ref().is_some_and(|d| {
            d.surface == id && (d.session.crossed_threshold() || d.session.is_pending_leave())
        })
    }

    fn pending_drag_leave_timeout(&self, now: Instant) -> Option<Duration> {
        self.active_drag.as_ref().and_then(|d| {
            d.session
                .pending_leave_remaining(now, DRAG_LEAVE_GRACE_DURATION)
        })
    }

    fn expire_stale_drag_leave_grace(&mut self, now: Instant) {
        let expired_surface = self.active_drag.as_ref().and_then(|d| {
            d.session
                .has_leave_grace_expired(now, DRAG_LEAVE_GRACE_DURATION)
                .then_some(d.surface)
        });
        if let Some(surface_id) = expired_surface {
            self.finish_or_cancel_active_drag(surface_id);
            clear_pointer_hover_if_matches(&mut self.hovered_surface, surface_id, &mut self.events);
        }
    }

    fn find_wl_output_by_global_id(&self, global_id: u32) -> Option<WlOutput> {
        self.output_state.outputs().find(|out| {
            self.output_state
                .info(out)
                .is_some_and(|info| info.id == global_id)
        })
    }

    /// Map a `SurfaceEntry` onto Wayland (`LayerSurface` in `OverlaySurface` mode or borderless
    /// `Window` in `GracefulFallback` mode) if `entry.visible` and not yet mapped.
    fn map_surface(&mut self, id: SurfaceId) {
        let (logical_w, logical_h, position, layer, visible, already_mapped) = {
            let Some(entry) = self.entry(id) else {
                return;
            };
            (
                entry.logical_width.max(1),
                entry.logical_height.max(1),
                entry.position,
                entry.layer,
                entry.visible,
                entry.mapped.is_some(),
            )
        };
        if !visible || already_mapped {
            return;
        }

        let resolved_affinity = self.output_affinity.resolve();
        if self.overlay_mode == OverlayMode::OverlaySurface
            && (self.output_logical_size.is_none() || resolved_affinity.desired_binding.is_none())
        {
            if let Some(entry) = self.entry_mut(id) {
                entry.needs_remap = true;
            }
            return;
        }

        let target_layer_binding = if self.overlay_mode == OverlayMode::OverlaySurface {
            resolved_affinity.desired_binding
        } else {
            None
        };
        let target_wl_output = match &target_layer_binding {
            Some(OutputBinding::Pinned { global_id, .. }) => {
                let Some(wl_out) = self.find_wl_output_by_global_id(*global_id) else {
                    if let Some(entry) = self.entry_mut(id) {
                        entry.needs_remap = true;
                    }
                    return;
                };
                Some(wl_out)
            }
            _ => None,
        };

        let wl_surface = self.compositor.create_surface(&self.qh);
        let viewport = self
            .viewporter
            .as_ref()
            .map(|vp| vp.get_viewport(&wl_surface, &self.qh, ()));
        let fractional_scale = self
            .fractional_scale_manager
            .as_ref()
            .map(|mgr| mgr.get_fractional_scale(&wl_surface, &self.qh, id));

        let wants_keyboard =
            self.inline_chat.is_active_on(id) || self.popup_controller.parent_surface() == Some(id);
        let role = if self.overlay_mode == OverlayMode::OverlaySurface {
            let Some(layer_shell) = &self.layer_shell else {
                return;
            };
            let ls = layer_shell.create_layer_surface(
                &self.qh,
                wl_surface,
                layer.into(),
                Some(id.namespace()),
                target_wl_output.as_ref(),
            );
            ls.set_anchor(Anchor::TOP | Anchor::LEFT);
            ls.set_exclusive_zone(-1);
            ls.set_keyboard_interactivity(if wants_keyboard {
                KeyboardInteractivity::OnDemand
            } else {
                KeyboardInteractivity::None
            });
            ls.set_size(logical_w, logical_h);
            ls.set_margin(position.1, 0, 0, position.0);
            ls.commit();
            SurfaceRole::Layer(ls)
        } else if let Some(xdg_shell) = &self.xdg_shell {
            let win =
                xdg_shell.create_window(wl_surface, WindowDecorations::RequestClient, &self.qh);
            win.set_title(id.title());
            win.set_app_id(id.app_id());
            win.set_min_size(Some((logical_w, logical_h)));
            win.set_max_size(Some((logical_w, logical_h)));
            win.commit();
            SurfaceRole::Toplevel(win)
        } else {
            return;
        };

        let present_id = PresentSurfaceId(self.next_present_surface_id);
        self.next_present_surface_id = self.next_present_surface_id.saturating_add(1);

        if let Some(entry) = self.entry_mut(id) {
            entry.needs_remap = false;
            entry.mapped = Some(MappedSurface {
                role,
                output_binding: target_layer_binding,
                viewport,
                fractional_scale,
                preferred_scale_120: None,
                integer_scale: 1,
                tracking: PresentTrackingState::new(present_id),
                buffers: Vec::with_capacity(2),
            });
        }
    }

    fn remap_pending_surfaces(&mut self) {
        if self.output_logical_size.is_none() && self.overlay_mode == OverlayMode::OverlaySurface {
            return;
        }
        let order = match &self.guest {
            Some(guest) if self.main.layer > guest.layer => {
                [SurfaceId::VisitGuest, SurfaceId::Main]
            }
            _ => [SurfaceId::Main, SurfaceId::VisitGuest],
        };
        for id in order {
            let should_remap = self
                .entry(id)
                .is_some_and(|e| e.visible && (e.mapped.is_none() || e.needs_remap));
            if should_remap {
                tracing::info!("re-mapping Wayland surface {:?} on active output", id);
                self.map_surface(id);
            }
        }
    }

    fn unmap_surface(&mut self, id: SurfaceId) {
        if self.popup_controller.parent_surface() == Some(id) {
            self.close_active_popup(true);
        }
        if id == SurfaceId::Main {
            self.output_affinity.clear_main_surface_enter();
        }
        if self.inline_chat.is_active_on(id) {
            self.set_inline_chat(id, false, true);
        }
        unmap_surface_slot(
            id,
            &mut self.main,
            &mut self.guest,
            &mut self.unmapped_surfaces,
            &mut self.hovered_surface,
            &mut self.active_drag,
            &mut self.events,
        );
    }

    fn unmap_all_for_shutdown(&mut self) {
        self.close_active_popup(false);
        self.unmap_surface(SurfaceId::VisitGuest);
        self.unmap_surface(SurfaceId::Main);
    }

    fn release_all_surfaces<R: PetRenderer + ?Sized>(&mut self, renderer: &mut R) {
        if let Some(slot) = self.popup_controller.active_mut() {
            slot.handle.buffers.clear();
            slot.present.needs_redraw = true;
            slot.present.force_immediate_present = true;
        }
        release_all_surface_slots(
            &mut self.main,
            &mut self.guest,
            &mut self.unmapped_surfaces,
            renderer,
            |m| m.tracking.present_id,
            |mapped| {
                mapped.buffers.clear();
                mapped.tracking.needs_redraw = true;
                mapped.tracking.force_immediate_present = true;
            },
        );
    }

    fn shutdown<R: PetRenderer + ?Sized>(&mut self, renderer: &mut R) {
        self.should_exit = true;
        self.pending_taps.clear();
        self.close_active_popup(false);
        for (_, handle) in self.foreign_toplevel_handles.drain() {
            handle.destroy();
        }
        if let Some(mgr) = self.foreign_toplevel_manager.take() {
            mgr.stop();
        }
        self.foreign_toplevel.on_manager_finished();
        self.output_affinity.clear_main_surface_enter();
        for id in [SurfaceId::VisitGuest, SurfaceId::Main] {
            if self.inline_chat.is_active_on(id) {
                self.set_inline_chat(id, false, true);
            }
        }
        let conn = self.conn.clone();
        shutdown_surface_slots(
            &mut self.main,
            &mut self.guest,
            &mut self.unmapped_surfaces,
            &mut self.hovered_surface,
            &mut self.active_drag,
            &mut self.events,
            renderer,
            |m| m.tracking.present_id,
            || {
                let _ = conn.flush();
            },
        );
    }

    /// Update `wl_surface.set_input_region` only when the effective region actually changed.
    /// Returns `true` if a new `wl_region` was set on the pending surface state.
    fn sync_surface_input_region(&mut self, id: SurfaceId) -> bool {
        let is_dragging = self.is_dragging_surface(id);
        let inline_active = self.inline_chat.is_active_on(id);
        let click_locked = self.click_through_locked;

        let desired = {
            let Some(entry) = self.entry(id) else {
                return false;
            };
            let Some(mapped) = entry.mapped.as_ref() else {
                return false;
            };
            let desired = effective_input_region(
                &entry.last_hit_mask,
                entry.logical_width,
                entry.logical_height,
                is_dragging,
                inline_active,
                click_locked,
            );
            if mapped.tracking.applied_input_region.as_deref() == Some(desired.as_slice()) {
                return false;
            }
            desired
        };

        let Ok(region) = Region::new(&self.compositor) else {
            return false;
        };
        for rect in &desired {
            region.add(rect.x, rect.y, rect.width, rect.height);
        }

        if let Some(mapped) = self.entry_mut(id).and_then(|e| e.mapped.as_mut()) {
            mapped
                .wl_surface()
                .set_input_region(Some(region.wl_region()));
            mapped.tracking.applied_input_region = Some(desired);
            true
        } else {
            false
        }
    }

    fn sync_text_input_for_surface(&mut self, surface: SurfaceId, cause: ChangeCause) {
        let target = self.entry(surface).and_then(|entry| {
            entry.mapped.as_ref().map(|mapped| {
                (
                    mapped.wl_surface().clone(),
                    (entry.logical_width, entry.logical_height),
                )
            })
        });
        if let Some((wl_surface, logical_size)) = target {
            self.text_input.enable_or_sync(
                &wl_surface,
                logical_size,
                self.inline_chat.compose(),
                cause,
            );
        }
    }

    fn clamp_to_known_output(&self, pos: (i32, i32), size: (u32, u32)) -> (i32, i32) {
        if let Some((mw, mh)) = self.output_logical_size {
            clamp_layer_margins(
                f64::from(pos.0),
                f64::from(pos.1),
                f64::from(size.0.max(1)),
                f64::from(size.1.max(1)),
                f64::from(mw),
                f64::from(mh),
            )
        } else {
            pos
        }
    }

    /// Synchronize `OutputAffinityTracker` from `OutputState`, emit output list / active output
    /// changes, unmap surfaces whose `OutputBinding` changed, clamp/recover margins, and remap.
    fn sync_outputs_and_affinity(
        &mut self,
        excluding_destroyed: Option<&WlOutput>,
        force_auto_remap: bool,
    ) {
        let mut tracked = Vec::new();
        let mut foreign_output_names = Vec::new();
        for out in self
            .output_state
            .outputs()
            .filter(|out| excluding_destroyed != Some(out))
        {
            if let Some(item) = self.extract_tracked_output(&out) {
                foreign_output_names.push((out.id(), item.name.clone()));
                tracked.push(item);
            }
        }
        self.output_affinity.replace_outputs(tracked);
        let mut foreign_changed = false;
        if let Some(destroyed) = excluding_destroyed {
            if self.foreign_toplevel.remove_output(&destroyed.id()) {
                foreign_changed = true;
            }
        }
        if self
            .foreign_toplevel
            .sync_output_names(foreign_output_names)
        {
            foreign_changed = true;
        }
        if foreign_changed {
            self.emit_foreign_toplevel_if_changed();
        }

        let desired_binding = self.output_affinity.resolve().desired_binding;
        if self.overlay_mode == OverlayMode::OverlaySurface {
            for id in [SurfaceId::VisitGuest, SurfaceId::Main] {
                let should_rebind =
                    self.entry(id)
                        .and_then(|e| e.mapped.as_ref())
                        .is_some_and(|mapped| {
                            should_rebind_layer_surface(
                                self.overlay_mode,
                                mapped.output_binding.as_ref(),
                                desired_binding.as_ref(),
                                force_auto_remap,
                            )
                        });
                if should_rebind {
                    self.unmap_surface(id);
                    if let Some(entry) = self.entry_mut(id) {
                        if entry.visible {
                            entry.needs_remap = true;
                        }
                    }
                }
            }
        }

        let resolved = self.output_affinity.resolve();
        let next_outputs_snapshot = (
            resolved.connected_outputs.clone(),
            resolved.active_output.clone(),
        );
        if self.last_emitted_outputs.as_ref() != Some(&next_outputs_snapshot) {
            self.last_emitted_outputs = Some(next_outputs_snapshot);
            self.events.push_back(WaylandEvent::OutputsChanged {
                outputs: resolved.connected_outputs,
                active_output: resolved.active_output,
            });
        }

        if let Some((mon_w, mon_h)) = resolved.active_logical_size {
            if self.output_logical_size != Some((mon_w, mon_h)) {
                self.output_logical_size = Some((mon_w, mon_h));
                self.events
                    .push_back(WaylandEvent::OutputLogicalSizeChanged {
                        width: mon_w,
                        height: mon_h,
                    });
            }
        } else {
            self.output_logical_size = None;
        }

        if let Some((mon_w, mon_h)) = resolved.active_logical_size {
            let waiting_for_auto_enter = matches!(
                resolved.desired_binding,
                Some(OutputBinding::CompositorChosen { .. })
            ) && !self.output_affinity.has_main_surface_enter();
            let (new_main_pos, emit_moved) = resolve_main_position_for_output(
                &mut self.main,
                (mon_w, mon_h),
                self.default_bottom_right_padding,
                waiting_for_auto_enter,
            );
            if new_main_pos != self.main.position {
                self.apply_live_surface_position(SurfaceId::Main, new_main_pos, emit_moved);
            }
            self.sync_docked_guest_position();
        }

        self.remap_pending_surfaces();
    }

    fn extract_tracked_output(&self, output: &WlOutput) -> Option<TrackedOutput> {
        let info = self.output_state.info(output)?;
        let name = info
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("output-{}", info.id));

        let description = info
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| {
                let make = info.make.trim();
                let model = info.model.trim();
                match (make.is_empty(), model.is_empty()) {
                    (true, true) => None,
                    (false, true) => Some(make.to_string()),
                    (true, false) => Some(model.to_string()),
                    (false, false) => Some(format!("{make} {model}")),
                }
            });

        let rotated = matches!(
            info.transform,
            Transform::_90 | Transform::_270 | Transform::Flipped90 | Transform::Flipped270
        );
        let mode_dims = info
            .modes
            .iter()
            .find(|m| m.current)
            .or_else(|| info.modes.iter().find(|m| m.preferred))
            .map(|m| m.dimensions);

        let (logical_size, scale) = match derive_output_logical_size_and_scale(
            info.logical_size,
            mode_dims,
            info.scale_factor,
            rotated,
        ) {
            Some((dims, s)) => (Some(dims), s),
            None => (None, f64::from(info.scale_factor.max(1))),
        };

        Some(TrackedOutput {
            global_id: info.id,
            name,
            description,
            logical_size,
            scale,
        })
    }

    fn apply_surface_position(&mut self, id: SurfaceId, pos: (i32, i32), emit_event: bool) {
        if let Some(entry) = self.entry_mut(id) {
            entry.desired_position = pos;
            entry.needs_origin_recovery = false;
            entry.awaiting_first_enter_recovery = false;
        }
        self.apply_live_surface_position(id, pos, emit_event);
    }

    fn apply_live_surface_position(&mut self, id: SurfaceId, pos: (i32, i32), emit_event: bool) {
        let clamped = {
            let Some(entry) = self.entry(id) else {
                return;
            };
            self.clamp_to_known_output(pos, (entry.logical_width, entry.logical_height))
        };

        let Some(entry) = self.entry_mut(id) else {
            return;
        };
        let changed = entry.position != clamped;
        entry.position = clamped;

        if let Some(mapped) = &entry.mapped {
            if let SurfaceRole::Layer(ls) = &mapped.role {
                ls.set_margin(clamped.1, 0, 0, clamped.0);
                if mapped.tracking.configured {
                    ls.commit();
                }
            }
        }

        if emit_event && changed {
            self.events.push_back(WaylandEvent::SurfaceMoved {
                surface: id,
                x: clamped.0,
                y: clamped.1,
            });
        }

        if id == SurfaceId::Main {
            self.sync_docked_guest_position();
        }
    }

    fn sync_docked_guest_position(&mut self) {
        let Some(guest) = &self.guest else {
            return;
        };
        let Some(dock_pos) = guest_dock_position(
            self.guest_dock_mode,
            self.main.position,
            (self.main.logical_width, self.main.logical_height),
            (guest.logical_width, guest.logical_height),
            self.output_logical_size,
        ) else {
            // In Free mode, still clamp live margin to output bounds without overwriting desired_position.
            let clamped = self.clamp_to_known_output(
                guest.desired_position,
                (guest.logical_width, guest.logical_height),
            );
            if clamped != guest.position {
                self.apply_live_surface_position(SurfaceId::VisitGuest, clamped, false);
            }
            return;
        };

        if dock_pos != guest.position {
            self.apply_surface_position(SurfaceId::VisitGuest, dock_pos, false);
        }
    }

    fn apply_surface_layer(&mut self, id: SurfaceId, layer: SurfaceLayer) {
        let Some(entry) = self.entry_mut(id) else {
            return;
        };
        if entry.layer == layer {
            return;
        }
        entry.layer = layer;
        if let Some(mapped) = &entry.mapped {
            if let SurfaceRole::Layer(ls) = &mapped.role {
                ls.set_layer(layer.into());
                if mapped.tracking.configured {
                    ls.commit();
                }
            }
        }
    }

    fn refresh_layer_policy(&mut self) {
        if self.guest.is_some() {
            let (main_layer, guest_layer) = layers_for_visit_stack(
                self.guest_dock_mode,
                self.main_priority_on_top,
                self.always_on_top,
                self.yield_on_fullscreen,
            );
            // Commit lower layer before upper layer for clean same-layer tie-breaking.
            if main_layer <= guest_layer {
                self.apply_surface_layer(SurfaceId::Main, main_layer);
                self.apply_surface_layer(SurfaceId::VisitGuest, guest_layer);
            } else {
                self.apply_surface_layer(SurfaceId::VisitGuest, guest_layer);
                self.apply_surface_layer(SurfaceId::Main, main_layer);
            }
        } else {
            let main_layer = layer_for_pet(self.always_on_top, self.yield_on_fullscreen);
            self.apply_surface_layer(SurfaceId::Main, main_layer);
        }
    }

    fn set_surface_keyboard_interactivity(&mut self, id: SurfaceId, intent: KeyboardFocusIntent) {
        let Some(entry) = self.entry(id) else {
            return;
        };
        let Some(mapped) = &entry.mapped else {
            return;
        };
        let surface_kind = match &mapped.role {
            SurfaceRole::Layer(_) => PopupParentKind::LayerSurface,
            SurfaceRole::Toplevel(_) => PopupParentKind::XdgToplevel,
        };
        let target_wl_surface = mapped.wl_surface().clone();
        let plan = plan_surface_keyboard_focus(
            surface_kind,
            intent,
            id.app_id(),
            target_wl_surface,
            &self.recent_input_serial,
            |surf| self.is_live_client_wl_surface(surf),
        );

        if let (SurfaceRole::Layer(ls), Some(interactivity)) =
            (&mapped.role, plan.layer_interactivity)
        {
            ls.set_keyboard_interactivity(interactivity);
            if intent == KeyboardFocusIntent::InlineChat
                && mapped.tracking.configured
                && mapped.tracking.has_presented_buffer
            {
                mapped.wl_surface().commit();
            }
        }
        if let (Some(activation), Some(req)) = (&self.xdg_activation, plan.activation_request) {
            activation.request_token_with_data(&self.qh, req);
        }
    }

    fn refresh_surface_inline_chat_scene(&mut self, id: SurfaceId) {
        let compose = self.inline_chat.compose_for(id).cloned();
        if let Some(entry) = self.entry_mut(id) {
            sync_scene_inline_chat(&mut entry.scene, compose);
            if let Some(mapped) = &mut entry.mapped {
                mapped.tracking.needs_redraw = true;
                mapped.tracking.force_immediate_present = true;
            }
        }
    }

    fn set_inline_chat(&mut self, surface: SurfaceId, active: bool, emit_close_event: bool) {
        if active {
            if self.entry(surface).is_none() {
                return;
            }
            if let Some(prev_surface) = self.inline_chat.open(surface) {
                self.set_surface_keyboard_interactivity(prev_surface, KeyboardFocusIntent::Disable);
                self.refresh_surface_inline_chat_scene(prev_surface);
                self.events.push_back(WaylandEvent::InlineChatClosed {
                    surface: prev_surface,
                });
            }

            self.set_surface_keyboard_interactivity(surface, KeyboardFocusIntent::InlineChat);
            self.refresh_surface_inline_chat_scene(surface);
            self.sync_text_input_for_surface(surface, ChangeCause::Other);
        } else if self.inline_chat.is_active_on(surface) {
            self.inline_chat.close();
            self.text_input.disable();
            self.set_surface_keyboard_interactivity(surface, KeyboardFocusIntent::Disable);
            self.refresh_surface_inline_chat_scene(surface);
            if emit_close_event {
                self.events
                    .push_back(WaylandEvent::InlineChatClosed { surface });
            }
        }
    }

    fn apply_command(&mut self, cmd: ShellCommand) {
        match cmd {
            ShellCommand::UpdateScene { surface, mut scene } => {
                let active_compose = self.inline_chat.compose_for(surface).cloned();
                sync_scene_inline_chat(&mut scene, active_compose);

                if let Some(entry) = self.entry_mut(surface) {
                    if entry.scene != *scene {
                        entry.scene = *scene;
                        if let Some(mapped) = &mut entry.mapped {
                            mapped.tracking.needs_redraw = true;
                        }
                    }
                }
            }
            ShellCommand::AttachGuest {
                mut scene,
                logical_size,
                position,
                dock_mode,
                visible,
            } => {
                self.guest_dock_mode = dock_mode;
                let (gw, gh) = logical_size
                    .map(|(w, h)| (w.max(1), h.max(1)))
                    .unwrap_or((self.main.logical_width, self.main.logical_height));

                let initial_pos = position
                    .or_else(|| {
                        let effective_mode = if dock_mode == GuestDockMode::Free {
                            GuestDockMode::Beside
                        } else {
                            dock_mode
                        };
                        guest_dock_position(
                            effective_mode,
                            self.main.position,
                            (self.main.logical_width, self.main.logical_height),
                            (gw, gh),
                            self.output_logical_size,
                        )
                    })
                    .unwrap_or((
                        self.main.position.0.saturating_sub(gw as i32 + 12),
                        self.main.position.1,
                    ));
                let clamped_pos = self.clamp_to_known_output(initial_pos, (gw, gh));

                let (_, guest_layer) = layers_for_visit_stack(
                    dock_mode,
                    self.main_priority_on_top,
                    self.always_on_top,
                    self.yield_on_fullscreen,
                );

                sync_scene_inline_chat(
                    &mut scene,
                    self.inline_chat.compose_for(SurfaceId::VisitGuest).cloned(),
                );

                let outcome = upsert_guest_entry(
                    &mut self.guest,
                    *scene,
                    (gw, gh),
                    clamped_pos,
                    guest_layer,
                    visible,
                );
                if outcome.scene_changed {
                    if let Some(mapped) = self.guest.as_mut().and_then(|g| g.mapped.as_mut()) {
                        mapped.tracking.needs_redraw = true;
                    }
                }
                if let Some((rw, rh)) = outcome.resize_to {
                    self.resize_surface(SurfaceId::VisitGuest, rw, rh);
                }
                if outcome.update_position {
                    self.apply_surface_position(SurfaceId::VisitGuest, clamped_pos, false);
                }
                match outcome.map_action {
                    GuestMapAction::Map => self.map_surface(SurfaceId::VisitGuest),
                    GuestMapAction::Unmap => self.unmap_surface(SurfaceId::VisitGuest),
                    GuestMapAction::StayUnmapped => {}
                }
                self.refresh_layer_policy();
            }
            ShellCommand::DetachGuest => {
                self.unmap_surface(SurfaceId::VisitGuest);
                self.guest = None;
                self.refresh_layer_policy();
            }
            ShellCommand::SetSurfaceVisible { surface, visible } => {
                if let Some(entry) = self.entry_mut(surface) {
                    if entry.visible == visible {
                        return;
                    }
                    entry.visible = visible;
                    if !visible {
                        entry.needs_remap = false;
                    }
                } else {
                    return;
                }

                if visible {
                    self.map_surface(surface);
                } else {
                    self.unmap_surface(surface);
                }
            }
            ShellCommand::SetLayer { surface, layer } => {
                self.apply_surface_layer(surface, layer);
            }
            ShellCommand::ApplyLayerPolicy {
                always_on_top,
                yield_on_fullscreen,
                dock_mode,
                main_priority_on_top,
            } => {
                self.always_on_top = always_on_top;
                self.yield_on_fullscreen = yield_on_fullscreen;
                self.main_priority_on_top = main_priority_on_top;
                if let Some(mode) = dock_mode {
                    self.guest_dock_mode = mode;
                }
                self.refresh_layer_policy();
                self.sync_docked_guest_position();
            }
            ShellCommand::SetOutputAffinity { display_id } => {
                if self.output_affinity.set_preferred_display_id(display_id) {
                    let force_auto_remap = self.output_affinity.preferred_display_id().is_none();
                    self.sync_outputs_and_affinity(None, force_auto_remap);
                }
            }
            ShellCommand::SetPosition { surface, x, y } => {
                self.apply_surface_position(surface, (x, y), false);
            }
            ShellCommand::SetLogicalSize {
                surface,
                width,
                height,
            } => {
                self.resize_surface(surface, width.max(1), height.max(1));
            }
            ShellCommand::SetClickThroughLocked { locked } => {
                if self.click_through_locked == locked {
                    return;
                }
                self.click_through_locked = locked;
                if locked {
                    self.close_active_popup(true);
                }
                for id in [SurfaceId::Main, SurfaceId::VisitGuest] {
                    if self.sync_surface_input_region(id) {
                        if let Some(mapped) = self.entry(id).and_then(|e| e.mapped.as_ref()) {
                            if mapped.tracking.configured {
                                mapped.wl_surface().commit();
                            }
                        }
                    }
                }
            }
            ShellCommand::SetInlineChat { surface, active } => {
                if active {
                    self.close_active_popup(true);
                }
                self.set_inline_chat(surface, active, true);
            }
            ShellCommand::OpenContextMenu {
                surface,
                x,
                y,
                serial,
                menu,
            } => {
                self.open_context_menu(surface, x, y, serial, *menu);
            }
            ShellCommand::UpdateContextMenu { menu } => {
                self.update_context_menu(*menu);
            }
            ShellCommand::CloseContextMenu => {
                self.close_active_popup(false);
            }
            ShellCommand::RequestRedraw { surface } => {
                if let Some(mapped) = self.entry_mut(surface).and_then(|e| e.mapped.as_mut()) {
                    mapped.tracking.needs_redraw = true;
                }
            }
            ShellCommand::Shutdown => {
                self.should_exit = true;
            }
        }
    }

    fn resize_surface(&mut self, id: SurfaceId, width: u32, height: u32) {
        let clamped_pos = {
            let Some(entry) = self.entry(id) else {
                return;
            };
            if entry.logical_width == width && entry.logical_height == height {
                return;
            }
            self.clamp_to_known_output(entry.desired_position, (width, height))
        };

        if let Some(entry) = self.entry_mut(id) {
            entry.logical_width = width;
            entry.logical_height = height;
            entry.position = clamped_pos;
            entry.last_hit_mask.clear();

            if let Some(mapped) = &mut entry.mapped {
                mapped.tracking.applied_input_region = None;
                mapped.tracking.needs_redraw = true;
                mapped.tracking.force_immediate_present = true;
                match &mapped.role {
                    SurfaceRole::Layer(ls) => {
                        ls.set_size(width, height);
                        ls.set_margin(clamped_pos.1, 0, 0, clamped_pos.0);
                    }
                    SurfaceRole::Toplevel(win) => {
                        win.set_min_size(Some((width, height)));
                        win.set_max_size(Some((width, height)));
                        win.set_window_geometry(0, 0, width, height);
                    }
                }
            }
        }

        if id == SurfaceId::Main {
            self.sync_docked_guest_position();
        }
    }

    /// Reap unmapped surfaces (`PetRenderer::release_surface` strictly before `WlSurface` drop),
    /// resolve queued left-click taps through `PetRenderer::hit_test`, and present dirty surfaces.
    fn present_dirty_surfaces(
        &mut self,
        renderer: &mut dyn PetRenderer,
    ) -> Result<(), WaylandError> {
        reap_unmapped_surfaces(&mut self.unmapped_surfaces, renderer, |m| {
            m.tracking.present_id
        });
        if self.should_exit {
            self.unmap_all_for_shutdown();
            reap_unmapped_surfaces(&mut self.unmapped_surfaces, renderer, |m| {
                m.tracking.present_id
            });
            return Ok(());
        }

        while let Some(tap) = self.pending_taps.pop_front() {
            if let Some(entry) = self.entry(tap.surface) {
                let zone = renderer.hit_test(
                    &entry.scene,
                    tap.logical_x as f32,
                    tap.logical_y as f32,
                    entry.logical_width as f32,
                    entry.logical_height as f32,
                );
                self.events.push_back(WaylandEvent::SurfaceClicked {
                    surface: tap.surface,
                    zone,
                });
            }
        }

        for id in [SurfaceId::Main, SurfaceId::VisitGuest] {
            self.present_single_surface(id, renderer)?;
        }
        self.present_context_menu_popup(renderer)?;
        Ok(())
    }

    fn present_single_surface(
        &mut self,
        id: SurfaceId,
        renderer: &mut dyn PetRenderer,
    ) -> Result<(), WaylandError> {
        let is_dragging = self.is_dragging_surface(id);
        let inline_chat_active = self.inline_chat.is_active_on(id);
        let click_through_locked = self.click_through_locked;

        #[cfg(feature = "renderer-3d")]
        let conn = &self.conn;
        let qh = self.qh.clone();
        let compositor = &self.compositor;
        let pool = &mut self.pool;
        let entry = match id {
            SurfaceId::Main => &mut self.main,
            SurfaceId::VisitGuest => match self.guest.as_mut() {
                Some(g) => g,
                None => return Ok(()),
            },
        };
        let Some(mapped) = entry.mapped.as_mut() else {
            return Ok(());
        };

        let scale_120 = mapped.effective_scale_120();
        let ctx = SurfacePresentContext {
            scene: &entry.scene,
            visible: entry.visible,
            logical_width: entry.logical_width,
            logical_height: entry.logical_height,
            scale_120,
            is_dragging,
            inline_chat_active,
            click_through_locked,
        };

        let mut target = ShmWaylandSurfaceAdapter {
            #[cfg(feature = "renderer-3d")]
            conn,
            #[cfg(feature = "renderer-3d")]
            present_id: mapped.tracking.present_id,
            compositor,
            qh: &qh,
            pool,
            role: &mapped.role,
            viewport: mapped.viewport.as_ref(),
            integer_scale: mapped.integer_scale,
            buffers: &mut mapped.buffers,
        };

        coordinate_surface_present(
            ctx,
            &mut mapped.tracking,
            &mut entry.last_hit_mask,
            renderer,
            &mut target,
        )?;
        Ok(())
    }

    fn on_drag_compositor_ack(&mut self, surface: SurfaceId, ack_seq: u64) {
        if let Some(drag) = &mut self.active_drag {
            if drag.surface == surface
                && try_ack_drag_sequence(&mut drag.pending_ack_min_seq, ack_seq)
            {
                drag.session.on_compositor_ack();
            }
        }
    }

    fn finish_or_cancel_active_drag(&mut self, surface_id: SurfaceId) {
        if !self
            .active_drag
            .as_ref()
            .is_some_and(|d| d.surface == surface_id)
        {
            return;
        }
        let drag = self.active_drag.take().expect("checked active_drag");
        if self.sync_surface_input_region(surface_id) {
            if let Some(mapped) = self.entry(surface_id).and_then(|e| e.mapped.as_ref()) {
                if mapped.tracking.configured {
                    mapped.wl_surface().commit();
                }
            }
        }
        if drag.session.crossed_threshold() {
            if drag.emitted_drag_start {
                self.events.push_back(WaylandEvent::SurfaceDragEnded {
                    surface: surface_id,
                });
            }
            if let Some(entry) = self.entry(surface_id) {
                self.events.push_back(WaylandEvent::SurfaceMoved {
                    surface: surface_id,
                    x: entry.position.0,
                    y: entry.position.1,
                });
            }
        }
    }

    fn bind_remaining_seat_capabilities(&mut self, qh: &QueueHandle<Self>) {
        let seats: Vec<WlSeat> = self.seat_state.seats().collect();
        for seat in seats {
            self.text_input.ensure_for_seat(&seat, qh);
            let Some(info) = self.seat_state.info(&seat) else {
                continue;
            };
            if info.has_keyboard && self.keyboard.is_none() {
                let kbd = self
                    .seat_state
                    .get_keyboard_with_repeat(
                        qh,
                        &seat,
                        None,
                        self.loop_handle.clone(),
                        Box::new(|state, _wl_kbd, event| {
                            state.handle_keyboard_press(event, true);
                        }),
                    )
                    .or_else(|_| self.seat_state.get_keyboard(qh, &seat, None));
                if let Ok(keyboard) = kbd {
                    self.keyboard = Some(keyboard);
                    self.keyboard_seat = Some(seat.clone());
                }
            }
            if info.has_pointer && self.pointer.is_none() {
                if let Ok(pointer) = self.seat_state.get_pointer(qh, &seat) {
                    self.pointer = Some(pointer);
                    self.pointer_seat = Some(seat);
                }
            }
        }
    }

    fn handle_drag_motion(&mut self, pos: (f64, f64)) {
        let Some(mut drag) = self.active_drag.take() else {
            return;
        };
        let surface_id = drag.surface;

        // Prioritize dragged cat in Free / CoType dual-cat stack.
        let want_main_top = surface_id == SurfaceId::Main;
        if self.guest.is_some()
            && matches!(
                self.guest_dock_mode,
                GuestDockMode::Free | GuestDockMode::CoType
            )
            && self.main_priority_on_top != want_main_top
        {
            self.main_priority_on_top = want_main_top;
            self.refresh_layer_policy();
        }

        let (win_w, win_h) = match self.entry(surface_id) {
            Some(e) => (
                f64::from(e.logical_width.max(1)),
                f64::from(e.logical_height.max(1)),
            ),
            None => return,
        };
        let mon_size = self
            .output_logical_size
            .map(|(w, h)| (f64::from(w), f64::from(h)))
            .unwrap_or((0.0, 0.0));

        let step = drag.session.on_motion(
            pos,
            (win_w, win_h),
            mon_size,
            &mut self.grab_coordinate_mode,
        );

        if step.just_started_drag && self.overlay_mode == OverlayMode::GracefulFallback {
            // Delegate interactive window drag directly to the compositor via `xdg_toplevel.move()`.
            if let (Some(seat), Some(mapped)) = (
                drag.seat.as_ref(),
                self.entry(surface_id).and_then(|e| e.mapped.as_ref()),
            ) {
                if let SurfaceRole::Toplevel(win) = &mapped.role {
                    win.move_(seat, drag.press_serial);
                }
            }
            return;
        }

        if let Some(detected) = step.detected_mode {
            tracing::info!("auto-probed Wayland Grab Coordinate Mode: {:?}", detected);
            self.events
                .push_back(WaylandEvent::GrabCoordinateModeDetected { mode: detected });
        }

        if step.just_started_drag && !drag.emitted_drag_start {
            drag.emitted_drag_start = true;
            drag.last_motion_at = Instant::now();
            self.events.push_back(WaylandEvent::SurfaceDragStarted {
                surface: surface_id,
            });
        }

        if let Some(target) = step.new_margin {
            let now = Instant::now();
            let dt = now
                .saturating_duration_since(drag.last_motion_at)
                .as_secs_f32()
                .max(0.004);
            drag.last_motion_at = now;
            let (vx, vy) = drag.vel_estimator.on_position(target, dt);
            if drag.emitted_drag_start {
                self.events.push_back(WaylandEvent::SurfaceDragged {
                    surface: surface_id,
                    vx,
                    vy,
                });
            }
        }

        self.active_drag = Some(drag);

        let region_changed = if step.just_started_drag {
            self.sync_surface_input_region(surface_id)
        } else {
            false
        };

        if let Some(target) = step.new_margin {
            self.set_layer_drag_margin(surface_id, target, step.request_compositor_ack);
        } else if region_changed {
            if let Some(mapped) = self.entry(surface_id).and_then(|e| e.mapped.as_ref()) {
                if mapped.tracking.configured {
                    mapped.wl_surface().commit();
                }
            }
        }
    }

    fn set_layer_drag_margin(&mut self, id: SurfaceId, target: (i32, i32), request_sync_ack: bool) {
        let mut committed_seq = None;
        if let Some(entry) = self.entry_mut(id) {
            entry.desired_position = target;
            entry.position = target;
            entry.needs_origin_recovery = false;
            entry.awaiting_first_enter_recovery = false;
            if let Some(mapped) = &mut entry.mapped {
                if let SurfaceRole::Layer(ls) = &mapped.role {
                    mapped.tracking.commit_seq = mapped.tracking.commit_seq.saturating_add(1);
                    committed_seq = Some(mapped.tracking.commit_seq);
                    ls.set_margin(target.1, 0, 0, target.0);
                    ls.commit();
                }
            }
        }
        if request_sync_ack {
            if let Some(seq) = committed_seq {
                if let Some(drag) = &mut self.active_drag {
                    if drag.surface == id {
                        drag.pending_ack_min_seq = Some(seq);
                    }
                }
                let _ = self
                    .conn
                    .display()
                    .sync(&self.qh, DragSyncData { surface: id, seq });
            }
        }
        if id == SurfaceId::Main {
            self.sync_docked_guest_position();
        }
    }

    fn handle_keyboard_press(&mut self, event: KeyEvent, is_repeat: bool) {
        if self.popup_controller.is_open() {
            match event.keysym {
                Keysym::Up | Keysym::KP_Up => {
                    self.events.push_back(WaylandEvent::ContextMenuKey {
                        key: ContextMenuKey::Up,
                    });
                }
                Keysym::Down | Keysym::KP_Down => {
                    self.events.push_back(WaylandEvent::ContextMenuKey {
                        key: ContextMenuKey::Down,
                    });
                }
                Keysym::Return | Keysym::KP_Enter | Keysym::space if !is_repeat => {
                    self.events.push_back(WaylandEvent::ContextMenuKey {
                        key: ContextMenuKey::Activate,
                    });
                }
                Keysym::Escape if !is_repeat => {
                    self.events.push_back(WaylandEvent::ContextMenuKey {
                        key: ContextMenuKey::Escape,
                    });
                }
                _ => {}
            }
            return;
        }

        let Some(active_surface) = self.inline_chat.active_surface() else {
            return;
        };
        if is_repeat
            && matches!(
                event.keysym,
                Keysym::Escape | Keysym::Return | Keysym::KP_Enter
            )
        {
            return;
        }

        let action =
            self.inline_chat
                .handle_key_press(event.keysym, event.utf8.as_deref(), self.modifiers);

        match action {
            InlineChatAction::Noop => {}
            InlineChatAction::Updated => {
                self.refresh_surface_inline_chat_scene(active_surface);
                self.sync_text_input_for_surface(active_surface, ChangeCause::Other);
            }
            InlineChatAction::Submitted { surface, text } => {
                self.text_input.disable();
                self.set_surface_keyboard_interactivity(surface, KeyboardFocusIntent::Disable);
                self.refresh_surface_inline_chat_scene(surface);
                self.events
                    .push_back(WaylandEvent::InlineChatSubmitted { surface, text });
                self.events
                    .push_back(WaylandEvent::InlineChatClosed { surface });
            }
            InlineChatAction::Closed { surface } => {
                self.text_input.disable();
                self.set_surface_keyboard_interactivity(surface, KeyboardFocusIntent::Disable);
                self.refresh_surface_inline_chat_scene(surface);
                self.events
                    .push_back(WaylandEvent::InlineChatClosed { surface });
            }
        }
    }
}

impl CompositorHandler for ShellState {
    fn scale_factor_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        surface: &WlSurface,
        new_factor: i32,
    ) {
        if self.is_active_popup_wl_surface(surface) {
            if let Some(slot) = self.popup_controller.active_mut() {
                let clean = new_factor.max(1);
                if slot.handle.integer_scale != clean {
                    slot.handle.integer_scale = clean;
                    if slot.handle.preferred_scale_120.is_none() || slot.handle.viewport.is_none() {
                        slot.present.needs_redraw = true;
                        slot.present.force_immediate_present = true;
                    }
                }
            }
            return;
        }
        let Some(id) = self.surface_id_for_wl(surface) else {
            return;
        };
        if let Some(mapped) = self.entry_mut(id).and_then(|e| e.mapped.as_mut()) {
            let clean = new_factor.max(1);
            if mapped.integer_scale != clean {
                mapped.integer_scale = clean;
                if mapped.preferred_scale_120.is_none() || mapped.viewport.is_none() {
                    mapped.tracking.needs_redraw = true;
                    mapped.tracking.force_immediate_present = true;
                }
            }
        }
    }

    fn transform_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &WlSurface,
        _new_transform: Transform,
    ) {
    }

    fn frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        surface: &WlSurface,
        _time: u32,
    ) {
        if self.is_active_popup_wl_surface(surface) {
            if let Some(slot) = self.popup_controller.active_mut() {
                slot.present.frame_callback_pending = false;
            }
            return;
        }
        let Some(id) = self.surface_id_for_wl(surface) else {
            return;
        };
        let mut frame_seq = None;
        if let Some(mapped) = self.entry_mut(id).and_then(|e| e.mapped.as_mut()) {
            mapped.tracking.frame_callback_pending = false;
            frame_seq = mapped.tracking.pending_frame_seq.take();
        }
        if let Some(seq) = frame_seq {
            self.on_drag_compositor_ack(id, seq);
        }
    }

    fn surface_enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        surface: &WlSurface,
        output: &WlOutput,
    ) {
        if self.surface_id_for_wl(surface) == Some(SurfaceId::Main) {
            if let Some(info) = self.output_state.info(output) {
                self.output_affinity.on_main_surface_enter(info.id);
            }
            self.sync_outputs_and_affinity(None, false);
        }
    }

    fn surface_leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        surface: &WlSurface,
        output: &WlOutput,
    ) {
        if self.surface_id_for_wl(surface) == Some(SurfaceId::Main) {
            if let Some(info) = self.output_state.info(output) {
                self.output_affinity.on_main_surface_leave(info.id);
            }
            self.sync_outputs_and_affinity(None, false);
        }
    }
}

impl OutputHandler for ShellState {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _output: WlOutput) {
        self.sync_outputs_and_affinity(None, false);
    }

    fn update_output(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _output: WlOutput) {
        self.sync_outputs_and_affinity(None, false);
    }

    fn output_destroyed(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, output: WlOutput) {
        self.sync_outputs_and_affinity(Some(&output), false);
    }
}

impl ShmHandler for ShellState {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl LayerShellHandler for ShellState {
    fn closed(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, layer: &LayerSurface) {
        let Some(id) = self.surface_id_for_layer(layer) else {
            return;
        };
        tracing::info!(
            "Overlay Surface {:?} closed by compositor (output hotplug / DPMS); standing by for remap",
            id
        );
        self.unmap_surface(id);
        record_layer_surface_closed(id, &mut self.main, &mut self.guest, &mut self.events);
    }

    fn configure(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _serial: u32,
    ) {
        let Some(id) = self.surface_id_for_layer(layer) else {
            return;
        };
        if let Some(entry) = self.entry_mut(id) {
            if configure.new_size.0 > 0 && configure.new_size.1 > 0 {
                entry.logical_width = configure.new_size.0;
                entry.logical_height = configure.new_size.1;
            }
            if let Some(mapped) = &mut entry.mapped {
                mapped.tracking.configured = true;
                mapped.tracking.needs_redraw = true;
                mapped.tracking.force_immediate_present = true;
            }
        }
    }
}

impl WindowHandler for ShellState {
    fn request_close(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, window: &Window) {
        let Some(id) = self.surface_id_for_window(window) else {
            return;
        };
        self.events
            .push_back(WaylandEvent::SurfaceClosed { surface: id });
        if id == SurfaceId::Main {
            self.should_exit = true;
        } else {
            self.unmap_surface(SurfaceId::VisitGuest);
            self.guest = None;
        }
    }

    fn configure(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        window: &Window,
        configure: WindowConfigure,
        _serial: u32,
    ) {
        let Some(id) = self.surface_id_for_window(window) else {
            return;
        };
        if let Some(entry) = self.entry_mut(id) {
            if let (Some(w), Some(h)) = configure.new_size {
                entry.logical_width = w.get();
                entry.logical_height = h.get();
            }
            if let Some(mapped) = &mut entry.mapped {
                mapped.tracking.configured = true;
                mapped.tracking.needs_redraw = true;
                mapped.tracking.force_immediate_present = true;
            }
        }
    }
}

impl ActivationHandler for ShellState {
    type RequestData = ActivationRequestSpec;

    fn new_token(&mut self, token: String, data: &Self::RequestData) {
        if let Some(activation) = &self.xdg_activation {
            if let Some(surface_id) = self.surface_id_for_wl(&data.target_surface) {
                if self.inline_chat.is_active_on(surface_id) && !self.popup_controller.is_open() {
                    activation.activate::<Self>(&data.target_surface, token);
                }
            }
        }
    }
}

impl SeatHandler for ShellState {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _conn: &Connection, qh: &QueueHandle<Self>, seat: WlSeat) {
        self.text_input.ensure_for_seat(&seat, qh);
    }

    fn new_capability(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        seat: WlSeat,
        capability: Capability,
    ) {
        self.text_input.ensure_for_seat(&seat, qh);

        if capability == Capability::Keyboard && self.keyboard.is_none() {
            let kbd = self
                .seat_state
                .get_keyboard_with_repeat(
                    qh,
                    &seat,
                    None,
                    self.loop_handle.clone(),
                    Box::new(|state, _wl_kbd, event| {
                        state.handle_keyboard_press(event, true);
                    }),
                )
                .or_else(|_| self.seat_state.get_keyboard(qh, &seat, None));

            if let Ok(keyboard) = kbd {
                self.keyboard = Some(keyboard);
                self.keyboard_seat = Some(seat.clone());
            }
        }

        if capability == Capability::Pointer && self.pointer.is_none() {
            if let Ok(pointer) = self.seat_state.get_pointer(qh, &seat) {
                self.pointer = Some(pointer);
                self.pointer_seat = Some(seat);
            }
        }
    }

    fn remove_capability(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        seat: WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard && self.keyboard_seat.as_ref() == Some(&seat) {
            if let Some(kbd) = self.keyboard.take() {
                kbd.release();
            }
            self.keyboard_seat = None;
            self.keyboard_focus_surface = None;
            self.modifiers = Modifiers::default();
            self.bind_remaining_seat_capabilities(qh);
        }
        if capability == Capability::Pointer && self.pointer_seat.as_ref() == Some(&seat) {
            if let Some(drag_surface) = self.active_drag.as_ref().map(|d| d.surface) {
                self.finish_or_cancel_active_drag(drag_surface);
            }
            if let Some(hovered_id) = self.hovered_surface.take() {
                self.events.push_back(WaylandEvent::PointerLeft {
                    surface: hovered_id,
                });
            }
            if let Some(ptr) = self.pointer.take() {
                ptr.release();
            }
            self.pointer_seat = None;
            self.bind_remaining_seat_capabilities(qh);
        }
    }

    fn remove_seat(&mut self, _conn: &Connection, qh: &QueueHandle<Self>, seat: WlSeat) {
        if self.pointer_seat.as_ref() == Some(&seat)
            || self
                .active_drag
                .as_ref()
                .and_then(|d| d.seat.as_ref())
                .is_some_and(|s| s == &seat)
        {
            if let Some(drag_surface) = self.active_drag.as_ref().map(|d| d.surface) {
                self.finish_or_cancel_active_drag(drag_surface);
            }
        }
        if self.last_pointer_seat.as_ref() == Some(&seat) {
            self.last_pointer_seat = None;
            if self.popup_controller.is_open() {
                self.close_active_popup(true);
            }
        }
        self.recent_input_serial.clear_for_seat(&seat);
        if self.pointer_seat.as_ref() == Some(&seat) {
            if let Some(hovered_id) = self.hovered_surface.take() {
                self.events.push_back(WaylandEvent::PointerLeft {
                    surface: hovered_id,
                });
            }
            if let Some(ptr) = self.pointer.take() {
                ptr.release();
            }
            self.pointer_seat = None;
        }
        if self.keyboard_seat.as_ref() == Some(&seat) {
            if let Some(kbd) = self.keyboard.take() {
                kbd.release();
            }
            self.keyboard_seat = None;
            self.keyboard_focus_surface = None;
            self.popup_keyboard_focused = false;
            self.modifiers = Modifiers::default();
        }
        if self.text_input.owns_seat(&seat) {
            self.text_input.release_seat_input();
        }
        self.bind_remaining_seat_capabilities(qh);
    }
}

impl KeyboardHandler for ShellState {
    fn enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &WlKeyboard,
        surface: &WlSurface,
        _serial: u32,
        _raw: &[u32],
        _keysyms: &[Keysym],
    ) {
        if self.is_active_popup_wl_surface(surface) {
            self.popup_keyboard_focused = true;
        } else {
            self.keyboard_focus_surface = self.surface_id_for_wl(surface);
        }
    }

    fn leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &WlKeyboard,
        surface: &WlSurface,
        _serial: u32,
    ) {
        if self.is_active_popup_wl_surface(surface) {
            self.popup_keyboard_focused = false;
        } else if self.surface_id_for_wl(surface) == self.keyboard_focus_surface {
            self.keyboard_focus_surface = None;
        }
    }

    fn press_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &WlKeyboard,
        serial: u32,
        event: KeyEvent,
    ) {
        if let Some(seat) = self.keyboard_seat.clone() {
            let focused_wl = if self.popup_keyboard_focused {
                self.popup_controller
                    .active()
                    .map(|s| s.handle.wl_surface().clone())
            } else {
                self.keyboard_focus_surface
                    .and_then(|id| self.entry(id))
                    .and_then(|e| e.mapped.as_ref())
                    .map(|m| m.wl_surface().clone())
            };
            self.recent_input_serial.record(seat, serial, focused_wl);
        }
        self.handle_keyboard_press(event, false);
    }

    fn release_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &WlKeyboard,
        _serial: u32,
        _event: KeyEvent,
    ) {
    }

    fn update_modifiers(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &WlKeyboard,
        _serial: u32,
        modifiers: Modifiers,
        _layout: u32,
    ) {
        self.modifiers = modifiers;
    }
}

impl PointerHandler for ShellState {
    fn pointer_frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        pointer: &WlPointer,
        events: &[PointerEvent],
    ) {
        let seat = pointer
            .data::<smithay_client_toolkit::seat::pointer::PointerData>()
            .map(|d| d.pointer_data().seat().clone());
        if let Some(ref s) = seat {
            self.last_pointer_seat = Some(s.clone());
        }

        for event in events {
            if self.is_active_popup_wl_surface(&event.surface) {
                match event.kind {
                    PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
                        self.events.push_back(WaylandEvent::ContextMenuPointerMove {
                            x: event.position.0,
                            y: event.position.1,
                        });
                    }
                    PointerEventKind::Leave { .. } => {
                        if let Some(slot) = self.popup_controller.active_mut() {
                            slot.pressed_button = None;
                        }
                        self.events.push_back(WaylandEvent::ContextMenuPointerLeave);
                    }
                    PointerEventKind::Press { button, serial, .. } => {
                        if let Some(ref s) = seat {
                            self.recent_input_serial.record(
                                s.clone(),
                                serial,
                                Some(event.surface.clone()),
                            );
                        }
                        if matches!(button, BTN_LEFT | BTN_RIGHT) {
                            if let Some(slot) = self.popup_controller.active_mut() {
                                slot.pressed_button = Some(button);
                            }
                        }
                    }
                    PointerEventKind::Release { button, serial, .. } => {
                        if let Some(ref s) = seat {
                            self.recent_input_serial.record(
                                s.clone(),
                                serial,
                                Some(event.surface.clone()),
                            );
                        }
                        let matched = self.popup_controller.active_mut().is_some_and(|slot| {
                            if slot.pressed_button == Some(button) {
                                slot.pressed_button = None;
                                true
                            } else {
                                false
                            }
                        });
                        if matched {
                            self.events
                                .push_back(WaylandEvent::ContextMenuPointerClick {
                                    x: event.position.0,
                                    y: event.position.1,
                                });
                        }
                    }
                    PointerEventKind::Axis { .. } => {}
                }
                continue;
            }

            let Some(surface_id) = self.surface_id_for_wl(&event.surface) else {
                continue;
            };

            match event.kind {
                PointerEventKind::Enter { .. } => {
                    record_pointer_hover_on(
                        &mut self.hovered_surface,
                        surface_id,
                        event.position,
                        &mut self.events,
                    );
                    let resume_drag = self.active_drag.as_mut().is_some_and(|drag| {
                        if drag.surface == surface_id && drag.session.is_pending_leave() {
                            drag.session.on_pointer_reenter();
                            true
                        } else {
                            false
                        }
                    });
                    if resume_drag {
                        self.handle_drag_motion(event.position);
                    }
                }
                PointerEventKind::Leave { .. } => {
                    let overlay_mode = self.overlay_mode;
                    let coord_mode = self.grab_coordinate_mode;
                    let hold_in_grace = self.active_drag.as_mut().is_some_and(|drag| {
                        drag.surface == surface_id
                            && matches!(
                                drag.session.on_pointer_leave(
                                    Instant::now(),
                                    overlay_mode,
                                    coord_mode,
                                    DRAG_LEAVE_GRACE_DURATION,
                                ),
                                DragLeaveDecision::HoldInGrace { .. }
                            )
                    });
                    if hold_in_grace {
                        if self.sync_surface_input_region(surface_id) {
                            if let Some(mapped) =
                                self.entry(surface_id).and_then(|e| e.mapped.as_ref())
                            {
                                if mapped.tracking.configured {
                                    mapped.wl_surface().commit();
                                }
                            }
                        }
                    } else {
                        self.finish_or_cancel_active_drag(surface_id);
                        if self.hovered_surface == Some(surface_id) {
                            self.hovered_surface = None;
                        }
                        self.events.push_back(WaylandEvent::PointerLeft {
                            surface: surface_id,
                        });
                    }
                }
                PointerEventKind::Motion { .. } => {
                    record_pointer_hover_on(
                        &mut self.hovered_surface,
                        surface_id,
                        event.position,
                        &mut self.events,
                    );
                    if self
                        .active_drag
                        .as_ref()
                        .is_some_and(|d| d.surface == surface_id)
                    {
                        self.handle_drag_motion(event.position);
                    }
                }
                PointerEventKind::Press { button, serial, .. } => {
                    if let Some(ref s) = seat {
                        self.recent_input_serial.record(
                            s.clone(),
                            serial,
                            Some(event.surface.clone()),
                        );
                    }
                    if self.click_through_locked {
                        continue;
                    }
                    if button == BTN_LEFT {
                        if self.popup_controller.is_open() {
                            self.close_active_popup(true);
                        }
                        let start_pos = self.entry(surface_id).map_or((0, 0), |e| e.position);
                        self.active_drag = Some(ActiveDrag {
                            surface: surface_id,
                            seat: seat.clone(),
                            press_serial: serial,
                            pending_ack_min_seq: None,
                            emitted_drag_start: false,
                            last_motion_at: Instant::now(),
                            vel_estimator: DragVelocityEstimator::new(start_pos),
                            session: LayerDragSession::new(start_pos, event.position),
                        });
                    } else if button == BTN_RIGHT {
                        if let Some(drag_surface) = self.active_drag.as_ref().map(|d| d.surface) {
                            self.finish_or_cancel_active_drag(drag_surface);
                        }
                        self.events.push_back(WaylandEvent::ContextMenuRequested {
                            surface: surface_id,
                            x: event.position.0,
                            y: event.position.1,
                            serial,
                        });
                    }
                }
                PointerEventKind::Release { button, serial, .. } => {
                    if let Some(ref s) = seat {
                        self.recent_input_serial.record(
                            s.clone(),
                            serial,
                            Some(event.surface.clone()),
                        );
                    }
                    if button == BTN_LEFT
                        && self
                            .active_drag
                            .as_ref()
                            .is_some_and(|d| d.surface == surface_id)
                    {
                        let crossed = self
                            .active_drag
                            .as_ref()
                            .is_some_and(|d| d.session.crossed_threshold());
                        if crossed {
                            self.finish_or_cancel_active_drag(surface_id);
                        } else {
                            self.active_drag = None;
                            // Restore tight click-through hit-mask immediately if pre-threshold
                            // drag-leave grace had temporarily expanded the surface input region.
                            if self.sync_surface_input_region(surface_id) {
                                if let Some(mapped) =
                                    self.entry(surface_id).and_then(|e| e.mapped.as_ref())
                                {
                                    if mapped.tracking.configured {
                                        mapped.wl_surface().commit();
                                    }
                                }
                            }
                            // < 6px tap: prioritize clicked cat in Free / CoType stack and queue hit-test.
                            let want_main_top = surface_id == SurfaceId::Main;
                            if self.guest.is_some()
                                && matches!(
                                    self.guest_dock_mode,
                                    GuestDockMode::Free | GuestDockMode::CoType
                                )
                                && self.main_priority_on_top != want_main_top
                            {
                                self.main_priority_on_top = want_main_top;
                                self.refresh_layer_policy();
                            }
                            self.pending_taps.push_back(PendingTap {
                                surface: surface_id,
                                logical_x: event.position.0,
                                logical_y: event.position.1,
                            });
                        }
                    }
                }
                PointerEventKind::Axis { .. } => {}
            }
        }
    }
}

impl PopupHandler for ShellState {
    fn configure(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        popup: &Popup,
        config: PopupConfigure,
    ) {
        let Some(gen) = self.popup_generation_for(popup) else {
            return;
        };
        let token = match config.kind {
            ConfigureKind::Reposition { token } => Some(token),
            _ => None,
        };
        self.popup_controller.on_configure(gen, token);
    }

    fn done(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, popup: &Popup) {
        let Some(gen) = self.popup_generation_for(popup) else {
            return;
        };
        self.dismiss_popup_by_generation(gen, true);
    }
}

delegate_compositor!(ShellState);
delegate_output!(ShellState);
delegate_shm!(ShellState);
delegate_seat!(ShellState);
delegate_keyboard!(ShellState);
delegate_pointer!(ShellState);
delegate_layer!(ShellState);
delegate_xdg_shell!(ShellState);
delegate_xdg_window!(ShellState);
delegate_xdg_popup!(ShellState);
delegate_activation!(ShellState, ActivationRequestSpec);
delegate_registry!(ShellState);

impl ProvidesRegistryState for ShellState {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }

    registry_handlers![OutputState, SeatState];
}

impl Dispatch<WpViewporter, ()> for ShellState {
    fn event(
        _: &mut Self,
        _: &WpViewporter,
        _: wp_viewporter::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WpViewport, ()> for ShellState {
    fn event(
        _: &mut Self,
        _: &WpViewport,
        _: wp_viewport::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WpFractionalScaleManagerV1, ()> for ShellState {
    fn event(
        _: &mut Self,
        _: &WpFractionalScaleManagerV1,
        _: wp_fractional_scale_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WpFractionalScaleV1, SurfaceId> for ShellState {
    fn event(
        state: &mut Self,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        surface_id: &SurfaceId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            let clean = scale.max(1);
            if let Some(mapped) = state.entry_mut(*surface_id).and_then(|e| e.mapped.as_mut()) {
                if mapped.preferred_scale_120 != Some(clean) {
                    mapped.preferred_scale_120 = Some(clean);
                    mapped.tracking.needs_redraw = true;
                    mapped.tracking.force_immediate_present = true;
                }
            }
        }
    }
}

impl Dispatch<WpFractionalScaleV1, PopupScaleTag> for ShellState {
    fn event(
        state: &mut Self,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        tag: &PopupScaleTag,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            let clean = scale.max(1);
            if let Some(slot) = state.popup_controller.active_mut() {
                if slot.generation == tag.generation
                    && slot.handle.preferred_scale_120 != Some(clean)
                {
                    slot.handle.preferred_scale_120 = Some(clean);
                    slot.present.needs_redraw = true;
                    slot.present.force_immediate_present = true;
                }
            }
        }
    }
}

impl Dispatch<ZwpTextInputManagerV3, ()> for ShellState {
    fn event(
        _: &mut Self,
        _: &ZwpTextInputManagerV3,
        _: zwp_text_input_manager_v3::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwpTextInputV3, ()> for ShellState {
    fn event(
        state: &mut Self,
        _: &ZwpTextInputV3,
        event: zwp_text_input_v3::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_text_input_v3::Event::Enter { surface } => {
                state.text_input.on_enter(surface.clone());
                if let Some(id) = state.surface_id_for_wl(&surface) {
                    if state.inline_chat.is_active_on(id) {
                        state.sync_text_input_for_surface(id, ChangeCause::Other);
                    }
                }
            }
            zwp_text_input_v3::Event::Leave { surface } => {
                let was_entered = state.text_input.on_leave(&surface);
                if was_entered && state.inline_chat.clear_preedit_on_leave() {
                    if let Some(active) = state.inline_chat.active_surface() {
                        state.refresh_surface_inline_chat_scene(active);
                    }
                }
            }
            zwp_text_input_v3::Event::PreeditString {
                text,
                cursor_begin,
                cursor_end,
            } => {
                state
                    .inline_chat
                    .stage_preedit_string(text, cursor_begin, cursor_end);
            }
            zwp_text_input_v3::Event::CommitString { text } => {
                state.inline_chat.stage_commit_string(text);
            }
            zwp_text_input_v3::Event::DeleteSurroundingText {
                before_length,
                after_length,
            } => {
                state
                    .inline_chat
                    .stage_delete_surrounding_text(before_length, after_length);
            }
            zwp_text_input_v3::Event::Done { serial } => {
                let outcome = state.inline_chat.apply_done();
                if let Some(active) = state.inline_chat.active_surface() {
                    if outcome.any_changed() {
                        state.refresh_surface_inline_chat_scene(active);
                    }
                    // Resend updated surrounding text & cursor rectangle ONLY when committed
                    // text/cursor changed and the Done serial matches our latest commit.
                    if outcome
                        .should_sync_surrounding_text(serial, state.text_input.commit_serial())
                    {
                        state.sync_text_input_for_surface(active, ChangeCause::InputMethod);
                    }
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<WlCallback, DragSyncData> for ShellState {
    fn event(
        state: &mut Self,
        _: &WlCallback,
        event: wl_callback::Event,
        data: &DragSyncData,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, wl_callback::Event::Done { .. }) {
            state.on_drag_compositor_ack(data.surface, data.seq);
        }
    }
}

impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for ShellState {
    wayland_client::event_created_child!(ShellState, ZwlrForeignToplevelManagerV1, [
        zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, ())
    ]);

    fn event(
        state: &mut Self,
        _manager: &ZwlrForeignToplevelManagerV1,
        event: zwlr_foreign_toplevel_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_foreign_toplevel_manager_v1::Event::Toplevel { toplevel } => {
                let id = toplevel.id();
                state.foreign_toplevel_handles.insert(id.clone(), toplevel);
                state.foreign_toplevel.on_toplevel_created(id);
            }
            zwlr_foreign_toplevel_manager_v1::Event::Finished => {
                for (_, handle) in state.foreign_toplevel_handles.drain() {
                    handle.destroy();
                }
                state.foreign_toplevel_manager = None;
                state.foreign_toplevel.on_manager_finished();
                state.emit_foreign_toplevel_if_changed();
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for ShellState {
    fn event(
        state: &mut Self,
        handle: &ZwlrForeignToplevelHandleV1,
        event: zwlr_foreign_toplevel_handle_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let id = handle.id();
        match event {
            zwlr_foreign_toplevel_handle_v1::Event::AppId { app_id } => {
                state.foreign_toplevel.on_app_id(&id, &app_id);
            }
            zwlr_foreign_toplevel_handle_v1::Event::OutputEnter { output } => {
                state.foreign_toplevel.on_output_enter(&id, output.id());
            }
            zwlr_foreign_toplevel_handle_v1::Event::OutputLeave { output } => {
                state.foreign_toplevel.on_output_leave(&id, &output.id());
            }
            zwlr_foreign_toplevel_handle_v1::Event::State { state: raw_bytes } => {
                state.foreign_toplevel.on_state_bytes(&id, &raw_bytes);
            }
            zwlr_foreign_toplevel_handle_v1::Event::Done => {
                if state.foreign_toplevel.on_done(&id) {
                    state.emit_foreign_toplevel_if_changed();
                }
            }
            zwlr_foreign_toplevel_handle_v1::Event::Closed => {
                let removed = state.foreign_toplevel.on_toplevel_closed(&id);
                state.foreign_toplevel_handles.remove(&id);
                handle.destroy();
                if removed {
                    state.emit_foreign_toplevel_if_changed();
                }
            }
            _ => {}
        }
    }
}

/// High-level native Wayland shell driving `Main` and `VisitGuest` pet surfaces.
pub struct WaylandShell {
    event_loop: EventLoop<'static, ShellState>,
    state: ShellState,
    cmd_sender: ShellCommandSender,
    waker: ShellWaker,
    local_commands: VecDeque<ShellCommand>,
}

impl std::fmt::Debug for WaylandShell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WaylandShell")
            .field("overlay_mode", &self.state.overlay_mode)
            .field("grab_coordinate_mode", &self.state.grab_coordinate_mode)
            .field("output_logical_size", &self.state.output_logical_size)
            .field("guest_attached", &self.state.guest.is_some())
            .field("should_exit", &self.state.should_exit)
            .finish()
    }
}

impl WaylandShell {
    /// Connect to the Wayland compositor, detect `OverlaySurface` vs `GracefulFallback`,
    /// bind fractional-scale / viewporter / `zwp_text_input_v3`, and map the `Main` pet surface.
    pub fn connect(config: WaylandShellConfig) -> Result<Self, WaylandError> {
        let conn = Connection::connect_to_env()?;
        let (globals, mut event_queue) = registry_queue_init(&conn)?;
        let qh = event_queue.handle();

        let event_loop: EventLoop<'static, ShellState> = EventLoop::try_new()?;
        let loop_handle = event_loop.handle();

        let (cmd_tx, cmd_rx) = channel::channel::<ShellCommand>();
        loop_handle
            .insert_source(cmd_rx, |evt, _metadata, state| {
                if let ChannelEvent::Msg(cmd) = evt {
                    state.apply_command(cmd);
                }
            })
            .map_err(|e| WaylandError::InsertWaylandSource(e.to_string()))?;

        let (ping, ping_source) = ping::make_ping().map_err(calloop::Error::IoError)?;
        loop_handle
            .insert_source(ping_source, |_evt, _metadata, _state| {})
            .map_err(|e| WaylandError::InsertWaylandSource(e.to_string()))?;

        let compositor = CompositorState::bind(&globals, &qh)?;
        let shm = Shm::bind(&globals, &qh)?;
        let pool = SlotPool::new(INITIAL_SHM_POOL_BYTES, &shm)?;

        let layer_shell = if config.force_xdg_fallback {
            None
        } else {
            LayerShell::bind(&globals, &qh).ok()
        };

        let (xdg_shell, overlay_mode, grab_coordinate_mode) = if layer_shell.is_some() {
            // Bind XdgShell alongside LayerShell so daemon-owned xdg_popup Pet Context Menus
            // attach cleanly via LayerSurface::get_popup (ADR 0011).
            let xdg = XdgShell::bind(&globals, &qh).ok();
            (
                xdg,
                OverlayMode::OverlaySurface,
                GrabCoordinateMode::Unprobed,
            )
        } else {
            tracing::warn!(
                "zwlr_layer_shell_v1 not advertised; activating xdg_toplevel Graceful Fallback"
            );
            let xdg = XdgShell::bind(&globals, &qh)?;
            (
                Some(xdg),
                OverlayMode::GracefulFallback,
                GrabCoordinateMode::CompositorToplevelMove,
            )
        };

        let xdg_activation = ActivationState::bind(&globals, &qh).ok();
        let viewporter = globals.bind::<WpViewporter, _, _>(&qh, 1..=1, ()).ok();
        let fractional_scale_manager = globals
            .bind::<WpFractionalScaleManagerV1, _, _>(&qh, 1..=1, ())
            .ok();
        let foreign_toplevel_manager = globals
            .bind::<ZwlrForeignToplevelManagerV1, _, _>(&qh, 1..=3, ())
            .ok();
        let has_foreign_toplevel = foreign_toplevel_manager.is_some();
        let text_input_manager = globals
            .bind::<ZwpTextInputManagerV3, _, _>(&qh, 1..=1, ())
            .ok();

        let (initial_pos, needs_origin_recovery) = match config.initial_position {
            Some((x, y)) if !should_recover_origin(x, y) => ((x, y), false),
            _ => ((0, 0), true),
        };

        let initial_layer = layer_for_pet(config.always_on_top, config.yield_on_fullscreen);

        let mut state = ShellState {
            conn: conn.clone(),
            qh: qh.clone(),
            loop_handle: loop_handle.clone(),
            registry_state: RegistryState::new(&globals),
            compositor,
            output_state: OutputState::new(&globals, &qh),
            seat_state: SeatState::new(&globals, &qh),
            shm,
            pool,
            layer_shell,
            xdg_shell,
            xdg_activation,
            viewporter,
            fractional_scale_manager,
            foreign_toplevel_manager,
            foreign_toplevel_handles: HashMap::new(),
            foreign_toplevel: ForeignToplevelTracker::new(has_foreign_toplevel),
            last_emitted_foreign_toplevel: CompositorAwarenessState::unavailable(),
            text_input: WaylandTextInput::new(text_input_manager),
            keyboard: None,
            keyboard_seat: None,
            keyboard_focus_surface: None,
            popup_keyboard_focused: false,
            modifiers: Modifiers::default(),
            pointer: None,
            pointer_seat: None,
            last_pointer_seat: None,
            recent_input_serial: RecentInputSerialTracker::new(),
            hovered_surface: None,
            overlay_mode,
            grab_coordinate_mode,
            output_affinity: OutputAffinityTracker::new(config.display_id),
            last_emitted_outputs: None,
            output_logical_size: None,
            default_bottom_right_padding: config.default_bottom_right_padding,
            always_on_top: config.always_on_top,
            yield_on_fullscreen: config.yield_on_fullscreen,
            click_through_locked: config.click_through_locked,
            guest_dock_mode: GuestDockMode::Beside,
            main_priority_on_top: true,
            main: SurfaceEntry {
                scene: config.initial_main_scene,
                logical_width: config.logical_width.max(1),
                logical_height: config.logical_height.max(1),
                desired_position: initial_pos,
                position: initial_pos,
                needs_origin_recovery,
                awaiting_first_enter_recovery: false,
                needs_remap: true,
                layer: initial_layer,
                visible: true,
                last_hit_mask: Vec::new(),
                mapped: None,
            },
            guest: None,
            next_present_surface_id: 1,
            unmapped_surfaces: Vec::new(),
            active_drag: None,
            inline_chat: InlineChatController::new(),
            popup_controller: PopupSlotController::new(),
            pending_taps: VecDeque::new(),
            events: VecDeque::new(),
            should_exit: false,
        };

        state
            .events
            .push_back(WaylandEvent::ModeDetected { mode: overlay_mode });
        if grab_coordinate_mode != GrabCoordinateMode::Unprobed {
            state
                .events
                .push_back(WaylandEvent::GrabCoordinateModeDetected {
                    mode: grab_coordinate_mode,
                });
        }

        // First roundtrip populates OutputState logical bounds and SeatState capabilities
        // BEFORE mapping Main so bottom-right placement applies on the very first commit!
        event_queue.roundtrip(&mut state)?;
        state.sync_outputs_and_affinity(None, false);
        if state.output_logical_size.is_none() {
            // Allow one extra roundtrip in case zxdg_output_v1 logical dimensions arrived late.
            event_queue.roundtrip(&mut state)?;
            state.sync_outputs_and_affinity(None, false);
        }
        for seat in state.seat_state.seats() {
            state.text_input.ensure_for_seat(&seat, &qh);
        }
        // Emit initial foreign-toplevel availability snapshot even when 0 desktop windows are open.
        state.emit_foreign_toplevel_if_changed();

        if state.output_logical_size.is_some()
            || state.overlay_mode == OverlayMode::GracefulFallback
        {
            state.map_surface(SurfaceId::Main);
            // Receive initial LayerSurface/Window configure + preferred_scale_120.
            event_queue.roundtrip(&mut state)?;
        } else {
            state.main.needs_remap = true;
            tracing::info!(
                "no active Wayland output with logical size > 0 at startup; standing by for output wake/hotplug"
            );
        }

        WaylandSource::new(conn, event_queue)
            .insert(loop_handle)
            .map_err(|e| WaylandError::InsertWaylandSource(e.to_string()))?;

        Ok(Self {
            event_loop,
            state,
            cmd_sender: ShellCommandSender { tx: cmd_tx },
            waker: ShellWaker { ping },
            local_commands: VecDeque::new(),
        })
    }

    /// Clone a thread-safe `ShellCommandSender` that queues commands and wakes `step()`.
    #[inline]
    pub fn command_sender(&self) -> ShellCommandSender {
        self.cmd_sender.clone()
    }

    /// Clone a thread-safe `ShellWaker` that interrupts a blocking `step()`.
    #[inline]
    pub fn waker(&self) -> ShellWaker {
        self.waker.clone()
    }

    /// Underlying Wayland `Connection`.
    #[inline]
    pub fn connection(&self) -> &Connection {
        &self.state.conn
    }

    /// Active Wayland presentation mode (`OverlaySurface` or `GracefulFallback`).
    #[inline]
    pub fn overlay_mode(&self) -> OverlayMode {
        self.state.overlay_mode
    }

    /// Detected compositor `Grab Coordinate Mode`.
    #[inline]
    pub fn grab_coordinate_mode(&self) -> GrabCoordinateMode {
        self.state.grab_coordinate_mode
    }

    /// Active output logical `(width, height)`, if advertised by the compositor.
    #[inline]
    pub fn output_logical_size(&self) -> Option<(u32, u32)> {
        self.state.output_logical_size
    }

    /// Snapshot of currently connected Wayland `wl_output`s tracked for `Output Affinity`.
    #[inline]
    pub fn connected_outputs(&self) -> Vec<ConnectedOutput> {
        self.state.output_affinity.resolve().connected_outputs
    }

    /// Connector name of the Wayland `wl_output` currently hosting the primary `Overlay Surface`.
    #[inline]
    pub fn active_output(&self) -> Option<String> {
        self.state.output_affinity.resolve().active_output
    }

    /// Configured `Output Affinity` preference (`None` = `Auto`).
    #[inline]
    pub fn output_affinity(&self) -> Option<&str> {
        self.state.output_affinity.preferred_display_id()
    }

    /// Returns `true` when the compositor advertised `zwp_text_input_manager_v3`.
    #[inline]
    pub fn has_text_input_v3(&self) -> bool {
        self.state.text_input.is_available()
    }

    /// Returns `true` when both `wp_fractional_scale_manager_v1` and `wp_viewporter` are active.
    #[inline]
    pub fn has_fractional_scale(&self) -> bool {
        self.state.fractional_scale_manager.is_some() && self.state.viewporter.is_some()
    }

    /// Returns `true` when `zwlr_foreign_toplevel_management_v1` was bound on this Wayland display.
    #[inline]
    pub fn has_foreign_toplevel(&self) -> bool {
        self.state.foreign_toplevel.is_available()
    }

    /// Current logical `(x, y)` margins of `surface`.
    #[inline]
    pub fn surface_position(&self, surface: SurfaceId) -> Option<(i32, i32)> {
        self.state.entry(surface).map(|e| e.position)
    }

    /// Current logical `(width, height)` of `surface`.
    #[inline]
    pub fn surface_logical_size(&self, surface: SurfaceId) -> Option<(u32, u32)> {
        self.state
            .entry(surface)
            .map(|e| (e.logical_width, e.logical_height))
    }

    /// Returns `true` when `SurfaceId::VisitGuest` is currently attached.
    #[inline]
    pub fn is_guest_attached(&self) -> bool {
        self.state.guest.is_some()
    }

    /// Returns `true` when inline chat is open on `surface`.
    #[inline]
    pub fn is_inline_chat_active(&self, surface: SurfaceId) -> bool {
        self.state.inline_chat.is_active_on(surface)
    }

    /// Inspect the live `InlineChatCompose` buffer if inline chat is open on `surface`.
    #[inline]
    pub fn inline_chat_compose(&self, surface: SurfaceId) -> Option<&InlineChatCompose> {
        self.state.inline_chat.compose_for(surface)
    }

    /// Returns `true` when the single-surface `xdg_popup` **Pet Context Menu** is currently open.
    #[inline]
    pub fn is_context_menu_open(&self) -> bool {
        self.state.popup_controller.is_open()
    }

    /// Inspect the live [`ContextMenuState`] if the **Pet Context Menu** popup is currently open.
    #[inline]
    pub fn active_context_menu(&self) -> Option<&ContextMenuState> {
        self.state.popup_controller.active().map(|s| &s.menu)
    }

    /// Returns `true` once shutdown has been requested or the primary surface closed.
    #[inline]
    pub fn should_exit(&self) -> bool {
        self.state.should_exit
    }

    /// Queue a `ShellCommand` locally for execution at the start of the next `step()`.
    pub fn enqueue_command(&mut self, command: ShellCommand) {
        self.local_commands.push_back(command);
    }

    /// Queue a batch of `ShellCommand`s locally.
    pub fn enqueue_commands(&mut self, commands: impl IntoIterator<Item = ShellCommand>) {
        self.local_commands.extend(commands);
    }

    /// Pump one iteration of the Wayland + `calloop` event loop, render any dirty surfaces
    /// via `renderer` (skipping clean/idle surfaces for ~0% idle CPU), flush the Wayland socket,
    /// and return all emitted `WaylandEvent`s.
    ///
    /// - `timeout = Some(Duration::ZERO)`: non-blocking poll.
    /// - `timeout = Some(d)`: wait up to `d` for Wayland / command-channel / waker activity.
    /// - `timeout = None`: block until the next Wayland / command-channel / waker wakeup.
    pub fn step(
        &mut self,
        renderer: &mut dyn PetRenderer,
        timeout: Option<Duration>,
    ) -> Result<Vec<WaylandEvent>, WaylandError> {
        while let Some(cmd) = self.local_commands.pop_front() {
            self.state.apply_command(cmd);
        }

        let now_before = Instant::now();
        self.state.expire_stale_drag_leave_grace(now_before);

        // Present already-dirty surfaces before blocking if initial configure already arrived.
        self.state.present_dirty_surfaces(renderer)?;
        let _ = self.state.conn.flush();

        let effective_timeout = clamp_poll_timeout_for_drag_grace(
            timeout,
            self.state.pending_drag_leave_timeout(Instant::now()),
        );
        self.event_loop
            .dispatch(effective_timeout, &mut self.state)?;

        self.state.expire_stale_drag_leave_grace(Instant::now());

        while let Some(cmd) = self.local_commands.pop_front() {
            self.state.apply_command(cmd);
        }

        self.state.present_dirty_surfaces(renderer)?;
        let _ = self.state.conn.flush();

        Ok(self.state.events.drain(..).collect())
    }

    /// Release per-surface renderer backing (`EGLSurface`/`wl_egl_window` or cached `wl_shm` buffers)
    /// across all mapped surfaces without unmapping the Wayland windows, marking them dirty for
    /// immediate re-presentation after a live `2D <-> 3D` backend switch (ADR 0007, ADR 0010).
    pub fn release_all_surfaces<R: PetRenderer + ?Sized>(&mut self, renderer: &mut R) {
        self.state.release_all_surfaces(renderer);
        self.waker.wake();
    }

    /// Deterministically unmap all managed surfaces, release per-surface renderer resources
    /// (`PetRenderer::release_surface`) strictly BEFORE dropping any `WlSurface` (ADR 0007),
    /// and flush the Wayland socket.
    pub fn shutdown<R: PetRenderer + ?Sized>(&mut self, renderer: &mut R) {
        self.local_commands.clear();
        self.state.shutdown(renderer);
    }

    /// Drive `WaylandShell` continuously at `frame_interval` until `should_exit()` becomes `true`
    /// or `on_tick(shell, elapsed_dt, events)` returns `false`, always running [`Self::shutdown`]
    /// on exit so renderer resources release strictly before Wayland surfaces drop.
    pub fn run<F>(
        &mut self,
        renderer: &mut dyn PetRenderer,
        frame_interval: Duration,
        mut on_tick: F,
    ) -> Result<(), WaylandError>
    where
        F: FnMut(&mut Self, Duration, Vec<WaylandEvent>) -> bool,
    {
        let mut last_tick = Instant::now();
        let res = (|| {
            let initial_events = self.step(renderer, Some(Duration::ZERO))?;
            if !on_tick(self, Duration::ZERO, initial_events) {
                return Ok(());
            }

            while !self.should_exit() {
                let events = self.step(renderer, Some(frame_interval))?;
                let now = Instant::now();
                let dt = now.saturating_duration_since(last_tick);
                last_tick = now;

                if !on_tick(self, dt, events) {
                    break;
                }
            }
            Ok(())
        })();
        self.shutdown(renderer);
        res
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurocat_core::GuestPetState;

    #[test]
    fn shell_config_from_profile_recovers_zero_origin_and_scales_dimensions() {
        let mut settings = ProfileSettings {
            x: Some(0),
            y: Some(0),
            scale: 1.5,
            always_on_top: true,
            yield_on_fullscreen: true,
            click_through_locked: true,
            ..Default::default()
        };
        let scene = RenderScene::main(PetState::from_profile(&settings));
        let cfg = WaylandShellConfig::from_profile(&settings, scene.clone());

        assert_eq!(cfg.initial_position, None); // (0, 0) triggers automatic bottom-right recovery
        assert_eq!(
            (cfg.logical_width, cfg.logical_height),
            scaled_logical_size(DEFAULT_LOGICAL_WIDTH, DEFAULT_LOGICAL_HEIGHT, 1.5)
        );
        assert!(cfg.always_on_top);
        assert!(cfg.yield_on_fullscreen);
        assert!(cfg.click_through_locked);

        settings.x = Some(1280);
        settings.y = Some(720);
        settings.display_id = Some("  DP-2  ".to_string());
        let cfg_saved = WaylandShellConfig::from_profile(&settings, scene);
        assert_eq!(cfg_saved.initial_position, Some((1280, 720)));
        assert_eq!(cfg_saved.display_id.as_deref(), Some("DP-2"));
    }

    #[test]
    fn output_switch_clamps_live_margin_non_destructively_and_restores_desired_position_on_reconnect(
    ) {
        let mut main = SurfaceEntry {
            scene: RenderScene::main(PetState::new("black")),
            logical_width: DEFAULT_LOGICAL_WIDTH,
            logical_height: DEFAULT_LOGICAL_HEIGHT,
            desired_position: (2197, 1046),
            position: (2197, 1046),
            needs_origin_recovery: false,
            awaiting_first_enter_recovery: false,
            needs_remap: false,
            layer: SurfaceLayer::Overlay,
            visible: true,
            last_hit_mask: Vec::new(),
            mapped: None,
        };

        // 1. Hot-unplug 2560x1440 external monitor -> temporarily falls back to 1440x900 internal display.
        //    Live position clamps to (1377, 834) without overwriting desired_position or emitting SurfaceMoved.
        let (fallback_pos, emit_on_fallback) = resolve_main_position_for_output(
            &mut main,
            (1440, 900),
            DEFAULT_BOTTOM_RIGHT_PADDING,
            false,
        );
        assert_eq!(fallback_pos, (1377, 834));
        assert!(!emit_on_fallback);
        assert_eq!(main.desired_position, (2197, 1046));

        // 2. Reconnect 2560x1440 external monitor -> returns to exact saved desired_position (2197, 1046)!
        let (restored_pos, emit_on_restore) = resolve_main_position_for_output(
            &mut main,
            (2560, 1440),
            DEFAULT_BOTTOM_RIGHT_PADDING,
            false,
        );
        assert_eq!(restored_pos, (2197, 1046));
        assert!(!emit_on_restore);
    }

    #[test]
    fn sync_scene_inline_chat_injects_and_clears_on_main_and_guest_scenes() {
        let compose = InlineChatCompose::new("你好", 6).with_preedit("ma", Some(2));

        let mut main_scene = RenderScene::main(PetState::new("black"));
        sync_scene_inline_chat(&mut main_scene, Some(compose.clone()));
        match &main_scene {
            RenderScene::Main(m) => assert_eq!(m.inline_chat.as_ref(), Some(&compose)),
            RenderScene::Guest(_) => panic!("expected Main scene"),
        }
        sync_scene_inline_chat(&mut main_scene, None);
        match &main_scene {
            RenderScene::Main(m) => assert!(m.inline_chat.is_none()),
            RenderScene::Guest(_) => panic!("expected Main scene"),
        }

        let mut guest_scene =
            RenderScene::guest(GuestPetState::new("KC-7K9M3P2", "好友", "ragdoll", true));
        sync_scene_inline_chat(&mut guest_scene, Some(compose.clone()));
        match &guest_scene {
            RenderScene::Guest(g) => assert_eq!(g.inline_chat.as_ref(), Some(&compose)),
            RenderScene::Main(_) => panic!("expected Guest scene"),
        }
        sync_scene_inline_chat(&mut guest_scene, None);
        match &guest_scene {
            RenderScene::Guest(g) => assert!(g.inline_chat.is_none()),
            RenderScene::Main(_) => panic!("expected Guest scene"),
        }
    }

    #[test]
    fn layer_surface_closure_marks_needs_remap_without_exiting_or_dropping_guest() {
        let mut main: SurfaceEntry = SurfaceEntry {
            scene: RenderScene::main(PetState::new("black")),
            logical_width: DEFAULT_LOGICAL_WIDTH,
            logical_height: DEFAULT_LOGICAL_HEIGHT,
            desired_position: (1200, 650),
            position: (1200, 650),
            needs_origin_recovery: false,
            awaiting_first_enter_recovery: false,
            needs_remap: false,
            layer: SurfaceLayer::Overlay,
            visible: true,
            last_hit_mask: Vec::new(),
            mapped: None,
        };
        let mut guest = Some(SurfaceEntry {
            scene: RenderScene::guest(GuestPetState::new("KC-9P4Q2W8", "糯米", "ragdoll", true)),
            logical_width: DEFAULT_LOGICAL_WIDTH,
            logical_height: DEFAULT_LOGICAL_HEIGHT,
            desired_position: (870, 650),
            position: (870, 650),
            needs_origin_recovery: false,
            awaiting_first_enter_recovery: false,
            needs_remap: false,
            layer: SurfaceLayer::Overlay,
            visible: true,
            last_hit_mask: Vec::new(),
            mapped: None,
        });
        let should_exit = false;
        let mut events = VecDeque::new();

        // Closing Main Overlay Surface (e.g. DPMS sleep / lid close / monitor unplug)
        record_layer_surface_closed(SurfaceId::Main, &mut main, &mut guest, &mut events);
        assert!(main.needs_remap);
        assert!(!should_exit, "layer-surface closure must not kill daemon");
        assert!(guest.is_some(), "active VisitGuest must stay attached");

        // Closing VisitGuest Overlay Surface during DPMS sleep also marks needs_remap without dropping guest
        record_layer_surface_closed(SurfaceId::VisitGuest, &mut main, &mut guest, &mut events);
        assert!(!should_exit);
        assert!(guest.as_ref().expect("guest preserved").needs_remap);
        assert_eq!(
            events.into_iter().collect::<Vec<_>>(),
            vec![
                WaylandEvent::OverlaySurfaceClosed {
                    surface: SurfaceId::Main,
                },
                WaylandEvent::OverlaySurfaceClosed {
                    surface: SurfaceId::VisitGuest,
                },
            ]
        );
    }

    #[test]
    fn sequence_gated_drag_ack_ignores_stale_pre_move_frame_callbacks() {
        let mut mode = GrabCoordinateMode::Unprobed;
        let mut session = LayerDragSession::new((1000, 600), (150.0, 160.0));
        let win = (315.0, 330.0);
        let mon = (1920.0, 1080.0);

        // Initial drag step (+20px right) commits at sequence 2 and arms probe
        let step1 = session.on_motion((170.0, 160.0), win, mon, &mut mode);
        assert!(step1.just_started_drag);
        assert!(step1.request_compositor_ack);
        let mut pending_ack_min_seq = Some(2_u64);

        // Stale frame callback registered at sequence 1 (before probe set_margin) must NOT ack!
        assert!(!try_ack_drag_sequence(&mut pending_ack_min_seq, 1));
        assert_eq!(pending_ack_min_seq, Some(2));

        // Pre-move pointer motion on wlroots (still at unshifted 171.0) stays gated while unacked
        let pre_ack_step = session.on_motion((171.0, 160.0), win, mon, &mut mode);
        assert_eq!(pre_ack_step.detected_mode, None);
        assert_eq!(mode, GrabCoordinateMode::Unprobed);

        // Post-move sync/frame callback at sequence >= 2 ACKs the probe cleanly
        assert!(try_ack_drag_sequence(&mut pending_ack_min_seq, 2));
        assert_eq!(pending_ack_min_seq, None);
        session.on_compositor_ack();

        // Next wlroots motion (shifted by -20px + 2px user motion = 152.0) accurately classifies LiveSurfaceOrigin!
        let post_ack_step = session.on_motion((152.0, 160.0), win, mon, &mut mode);
        assert_eq!(
            post_ack_step.detected_mode,
            Some(GrabCoordinateMode::LiveSurfaceOrigin)
        );
        assert_eq!(mode, GrabCoordinateMode::LiveSurfaceOrigin);
    }

    #[derive(Default)]
    struct MockWaylandPresentTarget {
        ops: Vec<&'static str>,
        commit_count: usize,
        shm_present_count: usize,
        egl_present_count: usize,
        cached_shm_buffers: usize,
        last_input_region: Vec<LogicalRect>,
        last_viewport: Option<(u32, u32)>,
        last_buffer_size: Option<(u32, u32)>,
        argb_bytes: Vec<u8>,
    }

    impl SurfacePresenter for MockWaylandPresentTarget {
        fn present_shm_argb8888(
            &mut self,
            physical_w: u32,
            physical_h: u32,
            fill_argb_le: &mut dyn FnMut(&mut [u8]),
        ) -> Result<(), PresentError> {
            self.ops.push("present_shm_commit");
            let len = (physical_w as usize) * (physical_h as usize) * 4;
            self.argb_bytes.resize(len, 0);
            fill_argb_le(&mut self.argb_bytes);
            self.last_buffer_size = Some((physical_w, physical_h));
            self.cached_shm_buffers = self.cached_shm_buffers.max(1);
            self.shm_present_count += 1;
            self.commit_count += 1;
            Ok(())
        }

        fn present_wayland_egl(
            &mut self,
            physical_w: u32,
            physical_h: u32,
            present_egl: &mut dyn FnMut(
                kurocat_render::WaylandEglHandles,
            ) -> Result<(), PresentError>,
        ) -> Result<(), PresentError> {
            // Mirrors `ShmWaylandSurfaceAdapter::present_wayland_egl`: drops cached SHM buffers
            // and delegates the single atomic commit strictly to `eglSwapBuffers` inside `present_egl`
            // (emitting ZERO extra `wl_surface.commit()` calls!).
            self.cached_shm_buffers = 0;
            self.last_buffer_size = Some((physical_w, physical_h));
            self.egl_present_count += 1;
            self.ops.push("present_wayland_egl");
            let sentinel_display = core::ptr::NonNull::<u8>::dangling().as_ptr().cast();
            let sentinel_surface = core::ptr::NonNull::<u8>::dangling().as_ptr().cast();
            present_egl(kurocat_render::WaylandEglHandles {
                surface_id: PresentSurfaceId(1),
                wl_display: sentinel_display,
                wl_surface: sentinel_surface,
            })
        }
    }

    impl WaylandSurfacePresentTarget for MockWaylandPresentTarget {
        fn stage_input_region(&mut self, rects: &[LogicalRect]) -> bool {
            self.ops.push("stage_input_region");
            self.last_input_region = rects.to_vec();
            true
        }

        fn stage_viewport_and_scale(&mut self, logical_w: u32, logical_h: u32) {
            self.ops.push("stage_viewport_and_scale");
            self.last_viewport = Some((logical_w, logical_h));
        }

        fn stage_window_geometry(&mut self, _logical_w: u32, _logical_h: u32) {
            self.ops.push("stage_window_geometry");
        }

        fn stage_frame_callback(&mut self) {
            self.ops.push("stage_frame_callback");
        }
    }

    #[test]
    fn presentation_coordinator_stages_analytic_hit_mask_and_commits_once_without_redundancy() {
        use kurocat_render::TinySkia2dRenderer;

        let mut renderer = TinySkia2dRenderer::new_headless_empty();
        let mut target = MockWaylandPresentTarget::default();
        let mut tracking = PresentTrackingState::new(PresentSurfaceId(1));
        tracking.configured = true;
        let mut last_hit_mask = Vec::new();

        let mut pet = PetState::new("black");
        let scene1 = RenderScene::main(pet.clone());

        // 1. Initial dirty frame at Niri 2.6667x (scale_120 = 320 -> 840x880 physical, 315x330 logical)
        let presented = coordinate_surface_present(
            SurfacePresentContext {
                scene: &scene1,
                visible: true,
                logical_width: 315,
                logical_height: 330,
                scale_120: 320,
                is_dragging: false,
                inline_chat_active: false,
                click_through_locked: false,
            },
            &mut tracking,
            &mut last_hit_mask,
            &mut renderer,
            &mut target,
        )
        .expect("present frame 1");

        assert!(presented);
        assert_eq!(target.commit_count, 1, "must commit strictly once");
        assert_eq!(target.shm_present_count, 1);
        assert_eq!(target.last_viewport, Some((315, 330)));
        assert_eq!(target.last_buffer_size, Some((840, 880)));
        assert!(!last_hit_mask.is_empty());
        assert_eq!(target.last_input_region, last_hit_mask);
        // All pending surface state must be staged strictly BEFORE the single buffer commit
        assert_eq!(
            target.ops,
            vec![
                "stage_input_region",
                "stage_viewport_and_scale",
                "stage_window_geometry",
                "stage_frame_callback",
                "present_shm_commit",
            ]
        );
        assert!(!tracking.needs_redraw);
        assert!(tracking.frame_callback_pending);

        // 2. Clean pass (!needs_redraw) -> 0 renders, 0 commits
        target.ops.clear();
        let clean_pass = coordinate_surface_present(
            SurfacePresentContext {
                scene: &scene1,
                visible: true,
                logical_width: 315,
                logical_height: 330,
                scale_120: 320,
                is_dragging: false,
                inline_chat_active: false,
                click_through_locked: false,
            },
            &mut tracking,
            &mut last_hit_mask,
            &mut renderer,
            &mut target,
        )
        .expect("clean pass");
        assert!(!clean_pass);
        assert_eq!(target.commit_count, 1);
        assert!(target.ops.is_empty());

        // 3. Dirty while frame callback still pending (without force_immediate_present) -> throttled (0 commits)
        tracking.needs_redraw = true;
        let throttled_pass = coordinate_surface_present(
            SurfacePresentContext {
                scene: &scene1,
                visible: true,
                logical_width: 315,
                logical_height: 330,
                scale_120: 320,
                is_dragging: false,
                inline_chat_active: false,
                click_through_locked: false,
            },
            &mut tracking,
            &mut last_hit_mask,
            &mut renderer,
            &mut target,
        )
        .expect("throttled pass");
        assert!(!throttled_pass);
        assert_eq!(target.commit_count, 1);

        // 4. Frame callback completes; eye blink updates interior pixels without changing silhouette hit-mask
        tracking.frame_callback_pending = false;
        pet.trigger_blink();
        let scene2 = RenderScene::main(pet);
        target.ops.clear();

        let presented2 = coordinate_surface_present(
            SurfacePresentContext {
                scene: &scene2,
                visible: true,
                logical_width: 315,
                logical_height: 330,
                scale_120: 320,
                is_dragging: false,
                inline_chat_active: false,
                click_through_locked: false,
            },
            &mut tracking,
            &mut last_hit_mask,
            &mut renderer,
            &mut target,
        )
        .expect("present frame 2");
        assert!(presented2);
        assert_eq!(target.commit_count, 2, "second frame commits strictly once");
        assert!(
            !target.ops.contains(&"stage_input_region"),
            "unchanged analytic hit-mask must not re-stage wl_region"
        );
    }

    #[test]
    fn presentation_coordinator_supports_direct_swap_renderer_with_single_commit_and_unmap_release_ordering(
    ) {
        use std::cell::RefCell;
        use std::rc::Rc;

        let shared_log: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let swap_commits: Rc<RefCell<usize>> = Rc::new(RefCell::new(0));

        // Simulates a v0.2.0 `glow` + `wayland-egl` renderer whose `eglSwapBuffers` commits directly
        // without calling `SurfacePresenter::present_shm_argb8888`.
        struct DirectSwapMockRenderer {
            log: Rc<RefCell<Vec<String>>>,
            swap_commits: Rc<RefCell<usize>>,
        }

        impl PetRenderer for DirectSwapMockRenderer {
            fn render_frame(
                &mut self,
                scene: &RenderScene,
                physical_w: u32,
                physical_h: u32,
                scale: f32,
            ) -> kurocat_render::RenderedFrame {
                let (lw, lh) =
                    kurocat_render::logical_size_from_physical(physical_w, physical_h, scale);
                kurocat_render::RenderedFrame {
                    surface: kurocat_render::RenderSurface::new(physical_w, physical_h),
                    logical_width: lw,
                    logical_height: lh,
                    scale,
                    hit_mask: self.hit_mask(scene, lw, lh),
                }
            }

            fn present_frame(
                &mut self,
                _scene: &RenderScene,
                geometry: PresentGeometry,
                _presenter: &mut dyn SurfacePresenter,
            ) -> Result<(), PresentError> {
                self.log
                    .borrow_mut()
                    .push(format!("direct_egl_swap:{}", geometry.surface_id.0));
                *self.swap_commits.borrow_mut() += 1;
                Ok(())
            }

            fn release_surface(&mut self, surface_id: PresentSurfaceId) {
                self.log
                    .borrow_mut()
                    .push(format!("release_surface:{}", surface_id.0));
            }
        }

        struct DropRecordingMappedSurface {
            id: PresentSurfaceId,
            log: Rc<RefCell<Vec<String>>>,
        }

        impl Drop for DropRecordingMappedSurface {
            fn drop(&mut self) {
                self.log
                    .borrow_mut()
                    .push(format!("drop_wl_surface:{}", self.id.0));
            }
        }

        let mut renderer = DirectSwapMockRenderer {
            log: Rc::clone(&shared_log),
            swap_commits: Rc::clone(&swap_commits),
        };
        let mut target = MockWaylandPresentTarget::default();
        let mut tracking = PresentTrackingState::new(PresentSurfaceId(7));
        tracking.configured = true;
        let mut last_hit_mask = Vec::new();
        let scene = RenderScene::guest(GuestPetState::new("KC-7K9M3P2", "糯米", "calico", true));

        let presented = coordinate_surface_present(
            SurfacePresentContext {
                scene: &scene,
                visible: true,
                logical_width: 315,
                logical_height: 330,
                scale_120: 240,
                is_dragging: false,
                inline_chat_active: false,
                click_through_locked: false,
            },
            &mut tracking,
            &mut last_hit_mask,
            &mut renderer,
            &mut target,
        )
        .expect("direct swap present");

        assert!(presented);
        assert_eq!(
            target.shm_present_count, 0,
            "direct 3D swap must not allocate or touch wl_shm"
        );
        assert_eq!(
            target.commit_count, 0,
            "shell target must not emit a redundant wl_surface.commit() around direct swap"
        );
        assert_eq!(
            *swap_commits.borrow(),
            1,
            "direct swapchain commits strictly once"
        );
        assert!(!target.last_input_region.is_empty());

        // Verify strict unmap destruction ordering: PetRenderer::release_surface runs BEFORE WlSurface drops!
        shared_log.borrow_mut().clear();
        let mut unmapped = vec![DropRecordingMappedSurface {
            id: PresentSurfaceId(7),
            log: Rc::clone(&shared_log),
        }];
        reap_unmapped_surfaces(&mut unmapped, &mut renderer, |s| s.id);
        assert!(unmapped.is_empty());
        assert_eq!(
            *shared_log.borrow(),
            vec![
                "release_surface:7".to_string(),
                "drop_wl_surface:7".to_string()
            ]
        );
    }

    #[test]
    fn shutdown_releases_active_and_queued_surfaces_strictly_before_wl_surface_drop_and_flushes() {
        use std::cell::RefCell;
        use std::rc::Rc;

        let shared_log: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));

        struct ShutdownMockRenderer {
            log: Rc<RefCell<Vec<String>>>,
        }

        impl PetRenderer for ShutdownMockRenderer {
            fn render_frame(
                &mut self,
                scene: &RenderScene,
                physical_w: u32,
                physical_h: u32,
                scale: f32,
            ) -> kurocat_render::RenderedFrame {
                let (lw, lh) =
                    kurocat_render::logical_size_from_physical(physical_w, physical_h, scale);
                kurocat_render::RenderedFrame {
                    surface: kurocat_render::RenderSurface::new(physical_w, physical_h),
                    logical_width: lw,
                    logical_height: lh,
                    scale,
                    hit_mask: self.hit_mask(scene, lw, lh),
                }
            }

            fn release_surface(&mut self, surface_id: PresentSurfaceId) {
                self.log
                    .borrow_mut()
                    .push(format!("release_surface:{}", surface_id.0));
            }
        }

        #[derive(Debug)]
        struct DropRecordingSurface {
            id: PresentSurfaceId,
            log: Rc<RefCell<Vec<String>>>,
        }

        impl Drop for DropRecordingSurface {
            fn drop(&mut self) {
                self.log
                    .borrow_mut()
                    .push(format!("drop_wl_surface:{}", self.id.0));
            }
        }

        let mut main = SurfaceEntry {
            scene: RenderScene::main(PetState::new("black")),
            logical_width: DEFAULT_LOGICAL_WIDTH,
            logical_height: DEFAULT_LOGICAL_HEIGHT,
            desired_position: (1200, 650),
            position: (1200, 650),
            needs_origin_recovery: false,
            awaiting_first_enter_recovery: false,
            needs_remap: false,
            layer: SurfaceLayer::Overlay,
            visible: true,
            last_hit_mask: Vec::new(),
            mapped: Some(DropRecordingSurface {
                id: PresentSurfaceId(1),
                log: Rc::clone(&shared_log),
            }),
        };
        let mut guest = Some(SurfaceEntry {
            scene: RenderScene::guest(GuestPetState::new("KC-9P4Q2W8", "糯米", "ragdoll", true)),
            logical_width: DEFAULT_LOGICAL_WIDTH,
            logical_height: DEFAULT_LOGICAL_HEIGHT,
            desired_position: (870, 650),
            position: (870, 650),
            needs_origin_recovery: false,
            awaiting_first_enter_recovery: false,
            needs_remap: false,
            layer: SurfaceLayer::Overlay,
            visible: true,
            last_hit_mask: Vec::new(),
            mapped: Some(DropRecordingSurface {
                id: PresentSurfaceId(2),
                log: Rc::clone(&shared_log),
            }),
        });
        let mut unmapped_surfaces = vec![DropRecordingSurface {
            id: PresentSurfaceId(99),
            log: Rc::clone(&shared_log),
        }];
        let mut hovered_surface = Some(SurfaceId::Main);
        let mut active_drag = None;
        let mut events = VecDeque::new();
        let mut renderer = ShutdownMockRenderer {
            log: Rc::clone(&shared_log),
        };

        shutdown_surface_slots(
            &mut main,
            &mut guest,
            &mut unmapped_surfaces,
            &mut hovered_surface,
            &mut active_drag,
            &mut events,
            &mut renderer,
            |s| s.id,
            || {
                shared_log
                    .borrow_mut()
                    .push("flush_wayland_socket".to_string());
            },
        );

        assert!(main.mapped.is_none());
        assert!(guest.as_ref().unwrap().mapped.is_none());
        assert!(unmapped_surfaces.is_empty());
        assert_eq!(hovered_surface, None);
        assert_eq!(
            *shared_log.borrow(),
            vec![
                "release_surface:99".to_string(),
                "drop_wl_surface:99".to_string(),
                "release_surface:2".to_string(),
                "drop_wl_surface:2".to_string(),
                "release_surface:1".to_string(),
                "drop_wl_surface:1".to_string(),
                "flush_wayland_socket".to_string(),
            ]
        );

        // Idempotent second shutdown emits zero duplicate release_surface calls
        shared_log.borrow_mut().clear();
        shutdown_surface_slots(
            &mut main,
            &mut guest,
            &mut unmapped_surfaces,
            &mut hovered_surface,
            &mut active_drag,
            &mut events,
            &mut renderer,
            |s| s.id,
            || {
                shared_log
                    .borrow_mut()
                    .push("flush_wayland_socket".to_string());
            },
        );
        assert_eq!(
            *shared_log.borrow(),
            vec!["flush_wayland_socket".to_string()]
        );
    }

    #[test]
    fn unmap_surface_emits_pointer_left_when_hovered_preventing_stuck_hover_fade_on_output_rebind()
    {
        let mut main: SurfaceEntry<()> = SurfaceEntry {
            scene: RenderScene::main(PetState::new("black")),
            logical_width: DEFAULT_LOGICAL_WIDTH,
            logical_height: DEFAULT_LOGICAL_HEIGHT,
            desired_position: (1200, 650),
            position: (1200, 650),
            needs_origin_recovery: false,
            awaiting_first_enter_recovery: false,
            needs_remap: false,
            layer: SurfaceLayer::Overlay,
            visible: true,
            last_hit_mask: Vec::new(),
            mapped: Some(()),
        };
        let mut guest: Option<SurfaceEntry<()>> = Some(SurfaceEntry {
            scene: RenderScene::guest(GuestPetState::new("KC-9P4Q2W8", "糯米", "ragdoll", true)),
            logical_width: DEFAULT_LOGICAL_WIDTH,
            logical_height: DEFAULT_LOGICAL_HEIGHT,
            desired_position: (870, 650),
            position: (870, 650),
            needs_origin_recovery: false,
            awaiting_first_enter_recovery: false,
            needs_remap: false,
            layer: SurfaceLayer::Overlay,
            visible: true,
            last_hit_mask: Vec::new(),
            mapped: Some(()),
        });
        let mut unmapped = Vec::new();
        let mut hovered_surface = None;
        let mut active_drag = None;
        let mut events = VecDeque::new();

        // 1. Pointer enters Main
        record_pointer_hover_on(
            &mut hovered_surface,
            SurfaceId::Main,
            (120.0, 140.0),
            &mut events,
        );
        assert_eq!(hovered_surface, Some(SurfaceId::Main));
        events.clear();

        // 2. Unmapping unhovered VisitGuest does NOT emit PointerLeft
        unmap_surface_slot(
            SurfaceId::VisitGuest,
            &mut main,
            &mut guest,
            &mut unmapped,
            &mut hovered_surface,
            &mut active_drag,
            &mut events,
        );
        assert!(events.is_empty());
        assert_eq!(hovered_surface, Some(SurfaceId::Main));

        // 3. Output Affinity rebind / hot-unplug unmaps hovered Main -> MUST emit PointerLeft and clear hover!
        unmap_surface_slot(
            SurfaceId::Main,
            &mut main,
            &mut guest,
            &mut unmapped,
            &mut hovered_surface,
            &mut active_drag,
            &mut events,
        );
        assert_eq!(hovered_surface, None);
        assert_eq!(
            events.into_iter().collect::<Vec<_>>(),
            vec![WaylandEvent::PointerLeft {
                surface: SurfaceId::Main,
            }]
        );
    }

    #[test]
    fn attach_guest_while_hidden_keeps_guest_unmapped_with_zero_transient_map_flicker() {
        let mut guest: Option<SurfaceEntry<()>> = None;
        let scene = RenderScene::guest(GuestPetState::new("KC-9P4Q2W8", "糯米", "ragdoll", true));

        // 1. Attach while hidden (visible = false) -> creates unmapped entry, requests StayUnmapped
        let outcome_hidden = upsert_guest_entry(
            &mut guest,
            scene.clone(),
            (DEFAULT_LOGICAL_WIDTH, DEFAULT_LOGICAL_HEIGHT),
            (870, 650),
            SurfaceLayer::Overlay,
            false,
        );
        assert_eq!(outcome_hidden.map_action, GuestMapAction::StayUnmapped);
        let entry = guest.as_ref().expect("guest attached");
        assert!(!entry.visible);
        assert!(!entry.needs_remap);
        assert!(entry.mapped.is_none());

        // 2. Re-attaching with visible = true promotes to visible and requests Map
        let outcome_visible = upsert_guest_entry(
            &mut guest,
            scene,
            (DEFAULT_LOGICAL_WIDTH, DEFAULT_LOGICAL_HEIGHT),
            (870, 650),
            SurfaceLayer::Overlay,
            true,
        );
        assert_eq!(outcome_visible.map_action, GuestMapAction::Map);
        assert!(guest.as_ref().unwrap().visible);
    }

    #[test]
    fn present_wayland_egl_commits_atomically_once_and_live_2d_3d_switch_releases_surfaces_before_backend_swap(
    ) {
        use kurocat_core::RenderMode;
        use std::cell::RefCell;
        use std::rc::Rc;

        let log: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let egl_swap_commits: Rc<RefCell<usize>> = Rc::new(RefCell::new(0));

        struct SwitchableMockRenderer {
            mode: RenderMode,
            log: Rc<RefCell<Vec<String>>>,
            egl_swap_commits: Rc<RefCell<usize>>,
        }

        impl SwitchableMockRenderer {
            fn set_mode(&mut self, next: RenderMode) {
                self.log
                    .borrow_mut()
                    .push(format!("set_mode:{}", next.as_wire_str()));
                self.mode = next;
            }
        }

        impl PetRenderer for SwitchableMockRenderer {
            fn render_frame(
                &mut self,
                scene: &RenderScene,
                physical_w: u32,
                physical_h: u32,
                scale: f32,
            ) -> kurocat_render::RenderedFrame {
                let (lw, lh) =
                    kurocat_render::logical_size_from_physical(physical_w, physical_h, scale);
                kurocat_render::RenderedFrame {
                    surface: kurocat_render::RenderSurface::new(physical_w, physical_h),
                    logical_width: lw,
                    logical_height: lh,
                    scale,
                    hit_mask: self.hit_mask(scene, lw, lh),
                }
            }

            fn present_frame(
                &mut self,
                _scene: &RenderScene,
                geometry: PresentGeometry,
                presenter: &mut dyn SurfacePresenter,
            ) -> Result<(), PresentError> {
                match self.mode {
                    RenderMode::TwoD => {
                        self.log
                            .borrow_mut()
                            .push(format!("present_2d_shm:{}", geometry.surface_id.0));
                        presenter.present_shm_argb8888(
                            geometry.physical_width,
                            geometry.physical_height,
                            &mut |dst| dst.fill(0x7F),
                        )
                    }
                    RenderMode::ThreeD => presenter.present_wayland_egl(
                        geometry.physical_width,
                        geometry.physical_height,
                        &mut |handles| {
                            assert!(!handles.wl_display.is_null());
                            assert!(!handles.wl_surface.is_null());
                            self.log
                                .borrow_mut()
                                .push(format!("egl_swap_buffers:{}", geometry.surface_id.0));
                            *self.egl_swap_commits.borrow_mut() += 1;
                            Ok(())
                        },
                    ),
                }
            }

            fn release_surface(&mut self, surface_id: PresentSurfaceId) {
                self.log.borrow_mut().push(format!(
                    "release_surface({}):{}",
                    self.mode.as_wire_str(),
                    surface_id.0
                ));
            }
        }

        struct FakeLiveSurface {
            tracking: PresentTrackingState,
            cached_shm_count: usize,
            log: Rc<RefCell<Vec<String>>>,
        }

        impl Drop for FakeLiveSurface {
            fn drop(&mut self) {
                self.log
                    .borrow_mut()
                    .push(format!("drop_wl_surface:{}", self.tracking.present_id.0));
            }
        }

        let mut renderer = SwitchableMockRenderer {
            mode: RenderMode::TwoD,
            log: Rc::clone(&log),
            egl_swap_commits: Rc::clone(&egl_swap_commits),
        };
        let mut target = MockWaylandPresentTarget::default();
        let scene = RenderScene::main(PetState::new("ragdoll"));

        let mut main_tracking = PresentTrackingState::new(PresentSurfaceId(1));
        main_tracking.configured = true;
        let mut guest_tracking = PresentTrackingState::new(PresentSurfaceId(2));
        guest_tracking.configured = true;

        let mut main_entry = SurfaceEntry {
            scene: scene.clone(),
            logical_width: DEFAULT_LOGICAL_WIDTH,
            logical_height: DEFAULT_LOGICAL_HEIGHT,
            desired_position: (1200, 650),
            position: (1200, 650),
            needs_origin_recovery: false,
            awaiting_first_enter_recovery: false,
            needs_remap: false,
            layer: SurfaceLayer::Overlay,
            visible: true,
            last_hit_mask: Vec::new(),
            mapped: Some(FakeLiveSurface {
                tracking: main_tracking,
                cached_shm_count: 1,
                log: Rc::clone(&log),
            }),
        };
        let mut guest_entry = Some(SurfaceEntry {
            scene: RenderScene::guest(GuestPetState::new("KC-9P4Q2W8", "糯米", "ragdoll", true)),
            logical_width: DEFAULT_LOGICAL_WIDTH,
            logical_height: DEFAULT_LOGICAL_HEIGHT,
            desired_position: (870, 650),
            position: (870, 650),
            needs_origin_recovery: false,
            awaiting_first_enter_recovery: false,
            needs_remap: false,
            layer: SurfaceLayer::Overlay,
            visible: true,
            last_hit_mask: Vec::new(),
            mapped: Some(FakeLiveSurface {
                tracking: guest_tracking,
                cached_shm_count: 1,
                log: Rc::clone(&log),
            }),
        });
        let mut unmapped: Vec<FakeLiveSurface> = Vec::new();

        // 1. Frame 1 in 2D (`wl_shm`)
        let presented_2d = coordinate_surface_present(
            SurfacePresentContext {
                scene: &main_entry.scene,
                visible: true,
                logical_width: 315,
                logical_height: 330,
                scale_120: 240,
                is_dragging: false,
                inline_chat_active: false,
                click_through_locked: false,
            },
            &mut main_entry.mapped.as_mut().unwrap().tracking,
            &mut main_entry.last_hit_mask,
            &mut renderer,
            &mut target,
        )
        .expect("2D frame");
        assert!(presented_2d);
        assert_eq!(target.shm_present_count, 1);
        assert_eq!(target.commit_count, 1);
        assert_eq!(target.cached_shm_buffers, 1);

        // 2. Live 2D -> 3D switch: release_all_surface_slots runs strictly BEFORE `set_mode(ThreeD)`
        //    and does NOT drop any live `WlSurface`!
        log.borrow_mut().clear();
        target.ops.clear();
        release_all_surface_slots(
            &mut main_entry,
            &mut guest_entry,
            &mut unmapped,
            &mut renderer,
            |m| m.tracking.present_id,
            |m| {
                m.cached_shm_count = 0;
                m.tracking.needs_redraw = true;
                m.tracking.force_immediate_present = true;
            },
        );
        renderer.set_mode(RenderMode::ThreeD);

        assert_eq!(
            *log.borrow(),
            vec![
                "release_surface(2d):2".to_string(),
                "release_surface(2d):1".to_string(),
                "set_mode:3d".to_string(),
            ]
        );
        assert_eq!(main_entry.mapped.as_ref().unwrap().cached_shm_count, 0);

        // 3. Immediate 3D frame via `present_wayland_egl` (even while prior frame_callback_pending is true,
        //    `force_immediate_present` forces immediate 3D re-present!)
        let presented_3d = coordinate_surface_present(
            SurfacePresentContext {
                scene: &main_entry.scene,
                visible: true,
                logical_width: 315,
                logical_height: 330,
                scale_120: 240,
                is_dragging: false,
                inline_chat_active: false,
                click_through_locked: false,
            },
            &mut main_entry.mapped.as_mut().unwrap().tracking,
            &mut main_entry.last_hit_mask,
            &mut renderer,
            &mut target,
        )
        .expect("3D EGL frame");
        assert!(presented_3d);
        assert_eq!(target.egl_present_count, 1);
        assert_eq!(
            target.cached_shm_buffers, 0,
            "present_wayland_egl must clear cached SHM buffers"
        );
        assert_eq!(
            target.commit_count, 1,
            "present_wayland_egl must emit ZERO redundant wl_surface.commit() calls after eglSwapBuffers"
        );
        assert_eq!(
            *egl_swap_commits.borrow(),
            1,
            "eglSwapBuffers commits atomically once"
        );
        assert_eq!(
            target.ops,
            vec![
                "stage_viewport_and_scale",
                "stage_window_geometry",
                "present_wayland_egl",
            ]
        );

        // 4. Live 3D -> 2D switch: `release_surface(3d)` runs strictly BEFORE `set_mode(TwoD)`!
        log.borrow_mut().clear();
        release_all_surface_slots(
            &mut main_entry,
            &mut guest_entry,
            &mut unmapped,
            &mut renderer,
            |m| m.tracking.present_id,
            |m| {
                m.cached_shm_count = 0;
                m.tracking.needs_redraw = true;
                m.tracking.force_immediate_present = true;
            },
        );
        renderer.set_mode(RenderMode::TwoD);
        assert_eq!(
            *log.borrow(),
            vec![
                "release_surface(3d):2".to_string(),
                "release_surface(3d):1".to_string(),
                "set_mode:2d".to_string(),
            ]
        );

        // 5. Shutdown still releases surfaces strictly BEFORE dropping `WlSurface`
        log.borrow_mut().clear();
        let mut hovered = None;
        let mut drag = None;
        let mut events = VecDeque::new();
        shutdown_surface_slots(
            &mut main_entry,
            &mut guest_entry,
            &mut unmapped,
            &mut hovered,
            &mut drag,
            &mut events,
            &mut renderer,
            |m| m.tracking.present_id,
            || {},
        );
        assert_eq!(
            *log.borrow(),
            vec![
                "release_surface(2d):2".to_string(),
                "drop_wl_surface:2".to_string(),
                "release_surface(2d):1".to_string(),
                "drop_wl_surface:1".to_string(),
            ]
        );
    }

    #[test]
    fn three_d_visit_guest_create_resize_hide_and_detach_releases_only_guest_without_disturbing_main(
    ) {
        use kurocat_core::CompanionProp;
        use std::cell::RefCell;
        use std::rc::Rc;

        let log: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));

        struct MultiSurface3dMockRenderer {
            log: Rc<RefCell<Vec<String>>>,
        }

        impl PetRenderer for MultiSurface3dMockRenderer {
            fn render_frame(
                &mut self,
                scene: &RenderScene,
                physical_w: u32,
                physical_h: u32,
                scale: f32,
            ) -> kurocat_render::RenderedFrame {
                let (lw, lh) =
                    kurocat_render::logical_size_from_physical(physical_w, physical_h, scale);
                kurocat_render::RenderedFrame {
                    surface: kurocat_render::RenderSurface::new(physical_w, physical_h),
                    logical_width: lw,
                    logical_height: lh,
                    scale,
                    hit_mask: self.hit_mask(scene, lw, lh),
                }
            }

            fn present_frame(
                &mut self,
                _scene: &RenderScene,
                geometry: PresentGeometry,
                presenter: &mut dyn SurfacePresenter,
            ) -> Result<(), PresentError> {
                presenter.present_wayland_egl(
                    geometry.physical_width,
                    geometry.physical_height,
                    &mut |handles| {
                        assert!(!handles.wl_display.is_null());
                        assert!(!handles.wl_surface.is_null());
                        self.log.borrow_mut().push(format!(
                            "egl_present:{}:{}x{}",
                            handles.surface_id.0, geometry.physical_width, geometry.physical_height
                        ));
                        Ok(())
                    },
                )
            }

            fn release_surface(&mut self, surface_id: PresentSurfaceId) {
                self.log
                    .borrow_mut()
                    .push(format!("release_surface:{}", surface_id.0));
            }
        }

        struct FakeLiveSurface {
            tracking: PresentTrackingState,
            log: Rc<RefCell<Vec<String>>>,
        }

        impl Drop for FakeLiveSurface {
            fn drop(&mut self) {
                self.log
                    .borrow_mut()
                    .push(format!("drop_wl_surface:{}", self.tracking.present_id.0));
            }
        }

        let mut renderer = MultiSurface3dMockRenderer {
            log: Rc::clone(&log),
        };
        let mut main_target = MockWaylandPresentTarget::default();
        let mut guest_target = MockWaylandPresentTarget::default();

        let mut main_tracking = PresentTrackingState::new(PresentSurfaceId(1));
        main_tracking.configured = true;
        let mut main_entry = SurfaceEntry {
            scene: RenderScene::main(PetState::new("ragdoll")),
            logical_width: DEFAULT_LOGICAL_WIDTH,
            logical_height: DEFAULT_LOGICAL_HEIGHT,
            desired_position: (1200, 650),
            position: (1200, 650),
            needs_origin_recovery: false,
            awaiting_first_enter_recovery: false,
            needs_remap: false,
            layer: SurfaceLayer::Overlay,
            visible: true,
            last_hit_mask: Vec::new(),
            mapped: Some(FakeLiveSurface {
                tracking: main_tracking,
                log: Rc::clone(&log),
            }),
        };
        let mut guest_entry: Option<SurfaceEntry<FakeLiveSurface>> = None;
        let mut unmapped: Vec<FakeLiveSurface> = Vec::new();
        let mut hovered = Some(SurfaceId::VisitGuest);
        let mut active_drag = None;
        let mut events = VecDeque::new();

        // 1. Present Main 3D Overlay Surface (`PresentSurfaceId(1)`)
        assert!(coordinate_surface_present(
            SurfacePresentContext {
                scene: &main_entry.scene,
                visible: true,
                logical_width: 315,
                logical_height: 330,
                scale_120: 120,
                is_dragging: false,
                inline_chat_active: false,
                click_through_locked: false,
            },
            &mut main_entry.mapped.as_mut().unwrap().tracking,
            &mut main_entry.last_hit_mask,
            &mut renderer,
            &mut main_target,
        )
        .expect("Main initial 3D present"));
        assert!(!main_entry.last_hit_mask.is_empty());

        // 2. Create & map VisitGuest 3D Overlay Surface (`PresentSurfaceId(2)`)
        let mut guest_pet = GuestPetState::new("KC-7K9M3P2", "糯米团子", "calico", true);
        guest_pet.set_prop(CompanionProp::Cafe);
        let attach_outcome = upsert_guest_entry(
            &mut guest_entry,
            RenderScene::guest(guest_pet.clone()),
            (315, 330),
            (870, 650),
            SurfaceLayer::Overlay,
            true,
        );
        assert_eq!(attach_outcome.map_action, GuestMapAction::Map);
        let mut guest_tracking = PresentTrackingState::new(PresentSurfaceId(2));
        guest_tracking.configured = true;
        guest_entry.as_mut().unwrap().mapped = Some(FakeLiveSurface {
            tracking: guest_tracking,
            log: Rc::clone(&log),
        });

        {
            let g = guest_entry.as_mut().unwrap();
            assert!(coordinate_surface_present(
                SurfacePresentContext {
                    scene: &g.scene,
                    visible: g.visible,
                    logical_width: g.logical_width,
                    logical_height: g.logical_height,
                    scale_120: 120,
                    is_dragging: false,
                    inline_chat_active: false,
                    click_through_locked: false,
                },
                &mut g.mapped.as_mut().unwrap().tracking,
                &mut g.last_hit_mask,
                &mut renderer,
                &mut guest_target,
            )
            .expect("VisitGuest 3D present"));
        }

        // 3. Resize VisitGuest independently (`315x330` -> `340x350` at 2.0x = `680x700`)
        guest_pet.set_prop(CompanionProp::Keyboard);
        let resize_outcome = upsert_guest_entry(
            &mut guest_entry,
            RenderScene::guest(guest_pet.clone()),
            (340, 350),
            (860, 640),
            SurfaceLayer::Overlay,
            true,
        );
        assert_eq!(resize_outcome.resize_to, Some((340, 350)));
        assert_eq!(resize_outcome.map_action, GuestMapAction::Map);
        {
            let g = guest_entry.as_mut().unwrap();
            g.logical_width = 340;
            g.logical_height = 350;
            let tracking = &mut g.mapped.as_mut().unwrap().tracking;
            tracking.needs_redraw = true;
            tracking.force_immediate_present = true;
            assert!(coordinate_surface_present(
                SurfacePresentContext {
                    scene: &g.scene,
                    visible: g.visible,
                    logical_width: g.logical_width,
                    logical_height: g.logical_height,
                    scale_120: 240,
                    is_dragging: false,
                    inline_chat_active: false,
                    click_through_locked: false,
                },
                tracking,
                &mut g.last_hit_mask,
                &mut renderer,
                &mut guest_target,
            )
            .expect("VisitGuest resized 3D present"));
        }

        // 4. Hide VisitGuest (`visible = false`): unmaps & releases ONLY VisitGuest (`id=2`)
        //    strictly before `drop_wl_surface:2`, leaving Main (`id=1`) completely undisturbed!
        log.borrow_mut().clear();
        let hide_outcome = upsert_guest_entry(
            &mut guest_entry,
            RenderScene::guest(guest_pet.clone()),
            (340, 350),
            (860, 640),
            SurfaceLayer::Overlay,
            false,
        );
        assert_eq!(hide_outcome.map_action, GuestMapAction::Unmap);
        unmap_surface_slot(
            SurfaceId::VisitGuest,
            &mut main_entry,
            &mut guest_entry,
            &mut unmapped,
            &mut hovered,
            &mut active_drag,
            &mut events,
        );
        reap_unmapped_surfaces(&mut unmapped, &mut renderer, |m| m.tracking.present_id);
        assert_eq!(
            *log.borrow(),
            vec![
                "release_surface:2".to_string(),
                "drop_wl_surface:2".to_string(),
            ],
            "hiding VisitGuest must release & drop ONLY VisitGuest in strict ADR 0007 order"
        );
        assert!(
            main_entry.mapped.is_some(),
            "Main WlSurface must remain mapped and untouched"
        );
        assert_eq!(
            hovered, None,
            "hover on hidden VisitGuest must clear cleanly"
        );

        // 5. Re-map VisitGuest (`PresentSurfaceId(3)`), then detach (`guest_entry = None`)
        //    and verify Main continues presenting 3D EGL frames without interruption!
        log.borrow_mut().clear();
        let remap_outcome = upsert_guest_entry(
            &mut guest_entry,
            RenderScene::guest(guest_pet),
            (315, 330),
            (870, 650),
            SurfaceLayer::Overlay,
            true,
        );
        assert_eq!(remap_outcome.map_action, GuestMapAction::Map);
        let mut guest_tracking_3 = PresentTrackingState::new(PresentSurfaceId(3));
        guest_tracking_3.configured = true;
        guest_entry.as_mut().unwrap().mapped = Some(FakeLiveSurface {
            tracking: guest_tracking_3,
            log: Rc::clone(&log),
        });

        unmap_surface_slot(
            SurfaceId::VisitGuest,
            &mut main_entry,
            &mut guest_entry,
            &mut unmapped,
            &mut hovered,
            &mut active_drag,
            &mut events,
        );
        guest_entry = None;
        reap_unmapped_surfaces(&mut unmapped, &mut renderer, |m| m.tracking.present_id);
        assert!(guest_entry.is_none());

        let main_tracking_ref = &mut main_entry.mapped.as_mut().unwrap().tracking;
        main_tracking_ref.needs_redraw = true;
        main_tracking_ref.force_immediate_present = true;
        assert!(coordinate_surface_present(
            SurfacePresentContext {
                scene: &main_entry.scene,
                visible: true,
                logical_width: 315,
                logical_height: 330,
                scale_120: 120,
                is_dragging: false,
                inline_chat_active: false,
                click_through_locked: false,
            },
            main_tracking_ref,
            &mut main_entry.last_hit_mask,
            &mut renderer,
            &mut main_target,
        )
        .expect("Main continues 3D presentation after VisitGuest detach"));

        assert_eq!(
            *log.borrow(),
            vec![
                "release_surface:3".to_string(),
                "drop_wl_surface:3".to_string(),
                "egl_present:1:315x330".to_string(),
            ]
        );
    }

    #[test]
    fn xdg_activation_request_builder_forwards_recent_seat_and_serial_and_handles_surface_or_seat_teardown(
    ) {
        let mut tracker = RecentInputSerialTracker::<u32, &'static str>::new();

        // 1. Before any user input event, gracefully falls back to seat_and_serial = None
        let initial_req = build_xdg_activation_request(
            SurfaceId::Main.app_id(),
            "main_wl_surface",
            &tracker,
            |s| *s == "main_wl_surface",
        );
        assert_eq!(
            initial_req,
            ActivationRequestSpec {
                app_id: Some("org.kurocat.wayland".to_string()),
                seat_and_serial: None,
                requesting_surface: Some("main_wl_surface"),
                target_surface: "main_wl_surface",
            }
        );

        // 2. Synthetic serial 0 is ignored; real pointer press/release serials update tracker
        tracker.record(7, 0, Some("main_wl_surface"));
        assert!(tracker.latest().is_none());

        tracker.record(7, 412, Some("main_wl_surface"));
        let main_req = build_xdg_activation_request(
            SurfaceId::Main.app_id(),
            "main_wl_surface",
            &tracker,
            |s| matches!(*s, "main_wl_surface" | "guest_wl_surface"),
        );
        assert_eq!(
            main_req,
            ActivationRequestSpec {
                app_id: Some("org.kurocat.wayland".to_string()),
                seat_and_serial: Some((7, 412)),
                requesting_surface: Some("main_wl_surface"),
                target_surface: "main_wl_surface",
            }
        );

        // 3. Cross-surface activation (e.g. Main received serial 412, activating VisitGuest)
        //    keeps Main as the focused requesting_surface while targeting VisitGuest!
        let guest_req = build_xdg_activation_request(
            SurfaceId::VisitGuest.app_id(),
            "guest_wl_surface",
            &tracker,
            |s| matches!(*s, "main_wl_surface" | "guest_wl_surface"),
        );
        assert_eq!(
            guest_req,
            ActivationRequestSpec {
                app_id: Some("org.kurocat.wayland.guest".to_string()),
                seat_and_serial: Some((7, 412)),
                requesting_surface: Some("main_wl_surface"),
                target_surface: "guest_wl_surface",
            }
        );

        // 4. If the most recent serial came from a popup surface that was just closed/destroyed,
        //    requesting_surface falls back safely to target_surface (never sending a dead WlSurface)
        tracker.record(7, 519, Some("closed_popup_wl_surface"));
        let after_popup_req = build_xdg_activation_request(
            SurfaceId::Main.app_id(),
            "main_wl_surface",
            &tracker,
            |s| *s == "main_wl_surface",
        );
        assert_eq!(after_popup_req.seat_and_serial, Some((7, 519)));
        assert_eq!(after_popup_req.requesting_surface, Some("main_wl_surface"));
        assert_eq!(after_popup_req.target_surface, "main_wl_surface");

        // 5. Removing seat 7 clears stale serials; removing an unrelated seat 99 preserves seat 7
        tracker.clear_for_seat(&99);
        assert!(tracker.latest().is_some());
        tracker.clear_for_seat(&7);
        assert!(tracker.latest().is_none());
    }

    #[test]
    fn inline_chat_requests_xdg_activation_for_both_layer_and_toplevel_while_popup_never_activates_parent(
    ) {
        let mut tracker = RecentInputSerialTracker::<u32, &'static str>::new();
        tracker.record(3, 884, Some("main_wl_surface"));

        // 1. Inline chat on LayerSurface (KDE Plasma 6 / KWin & wlr-layer-shell):
        //    sets KeyboardInteractivity::OnDemand AND requests xdg_activation_v1 with (seat, serial)!
        let layer_chat = plan_surface_keyboard_focus(
            PopupParentKind::LayerSurface,
            KeyboardFocusIntent::InlineChat,
            SurfaceId::Main.app_id(),
            "main_wl_surface",
            &tracker,
            |s| *s == "main_wl_surface",
        );
        assert_eq!(
            layer_chat.layer_interactivity,
            Some(KeyboardInteractivity::OnDemand)
        );
        assert_eq!(
            layer_chat.activation_request,
            Some(ActivationRequestSpec {
                app_id: Some("org.kurocat.wayland".to_string()),
                seat_and_serial: Some((3, 884)),
                requesting_surface: Some("main_wl_surface"),
                target_surface: "main_wl_surface",
            })
        );

        // 2. Inline chat on XdgToplevel (GNOME Mutter GracefulFallback):
        //    requests xdg_activation_v1 with (seat, serial) without layer interactivity.
        let toplevel_chat = plan_surface_keyboard_focus(
            PopupParentKind::XdgToplevel,
            KeyboardFocusIntent::InlineChat,
            SurfaceId::VisitGuest.app_id(),
            "guest_wl_surface",
            &tracker,
            |s| matches!(*s, "main_wl_surface" | "guest_wl_surface"),
        );
        assert_eq!(toplevel_chat.layer_interactivity, None);
        assert_eq!(
            toplevel_chat.activation_request,
            Some(ActivationRequestSpec {
                app_id: Some("org.kurocat.wayland.guest".to_string()),
                seat_and_serial: Some((3, 884)),
                requesting_surface: Some("main_wl_surface"),
                target_surface: "guest_wl_surface",
            })
        );

        // 3. Opening a context menu popup promotes LayerSurface parent to OnDemand WITHOUT
        //    requesting xdg_activation_v1 (so async activation NEVER races xdg_popup.grab),
        //    and does neither on XdgToplevel!
        let layer_popup = plan_surface_keyboard_focus(
            PopupParentKind::LayerSurface,
            KeyboardFocusIntent::PromoteParentForPopup,
            SurfaceId::Main.app_id(),
            "main_wl_surface",
            &tracker,
            |s| *s == "main_wl_surface",
        );
        assert_eq!(
            layer_popup.layer_interactivity,
            Some(KeyboardInteractivity::OnDemand)
        );
        assert_eq!(layer_popup.activation_request, None);

        let toplevel_popup = plan_surface_keyboard_focus(
            PopupParentKind::XdgToplevel,
            KeyboardFocusIntent::PromoteParentForPopup,
            SurfaceId::Main.app_id(),
            "main_wl_surface",
            &tracker,
            |s| *s == "main_wl_surface",
        );
        assert_eq!(toplevel_popup.layer_interactivity, None);
        assert_eq!(toplevel_popup.activation_request, None);

        // 4. Disabling restores LayerSurface to KeyboardInteractivity::None with no activation.
        let layer_disable = plan_surface_keyboard_focus(
            PopupParentKind::LayerSurface,
            KeyboardFocusIntent::Disable,
            SurfaceId::Main.app_id(),
            "main_wl_surface",
            &tracker,
            |s| *s == "main_wl_surface",
        );
        assert_eq!(
            layer_disable.layer_interactivity,
            Some(KeyboardInteractivity::None)
        );
        assert_eq!(layer_disable.activation_request, None);
    }

    #[test]
    fn pre_threshold_drag_leave_grace_tap_release_restores_click_through_hit_mask_region() {
        let hit_mask = vec![LogicalRect::new(60, 80, 180, 170)];
        let mut session = LayerDragSession::new((1200, 650), (120.0, 140.0));
        assert!(!session.crossed_threshold());
        assert!(!session.is_pending_leave());

        // 1. Before leave, surface input region equals the tight analytic hit-mask
        let initial_region = effective_input_region(&hit_mask, 315, 330, false, false, false);
        assert_eq!(initial_region, hit_mask);

        // 2. Momentary pointer leave before crossing 6px threshold enters HoldInGrace,
        //    causing `is_dragging` (`crossed_threshold() || is_pending_leave()`) to expand
        //    the surface input region to full `315x330` bounds.
        assert!(matches!(
            session.on_pointer_leave(
                Instant::now(),
                OverlayMode::OverlaySurface,
                GrabCoordinateMode::LiveSurfaceOrigin,
                DRAG_LEAVE_GRACE_DURATION,
            ),
            DragLeaveDecision::HoldInGrace { .. }
        ));
        assert!(session.is_pending_leave());
        let grace_dragging = session.crossed_threshold() || session.is_pending_leave();
        let expanded_region =
            effective_input_region(&hit_mask, 315, 330, grace_dragging, false, false);
        assert_eq!(expanded_region, vec![LogicalRect::new(0, 0, 315, 330)]);

        // 3. Re-enter with < 6px motion + BTN_LEFT release clears `active_drag` (`is_dragging = false`),
        //    and `sync_surface_input_region` detects `expanded_region != restored_region` and restores `hit_mask`!
        session.on_pointer_reenter();
        let mut coord_mode = GrabCoordinateMode::LiveSurfaceOrigin;
        let step = session.on_motion(
            (122.0, 141.0),
            (315.0, 330.0),
            (1920.0, 1080.0),
            &mut coord_mode,
        );
        assert!(!step.just_started_drag);
        assert!(!session.crossed_threshold());

        let restored_region = effective_input_region(&hit_mask, 315, 330, false, false, false);
        assert_ne!(expanded_region, restored_region);
        assert_eq!(restored_region, hit_mask);
    }
}
