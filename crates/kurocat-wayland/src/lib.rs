//! Native Wayland `Overlay Surface` (`zwlr_layer_surface_v1`), `Graceful Fallback` (`xdg_toplevel`),
//! `wp_fractional_scale_v1`, `zwp_text_input_v3`, and auto-probed `Grab Coordinate Mode` dragging.

pub mod foreign_toplevel;
pub mod geometry;
pub mod niri;
pub mod output;
pub mod popup;
pub mod shell;
pub mod text_input;

pub use foreign_toplevel::{
    encode_foreign_toplevel_states, parse_foreign_toplevel_state_bytes, ForeignToplevelFlags,
    ForeignToplevelTracker,
};
pub use kurocat_core::{CompositorAwarenessBackend, GrabCoordinateMode, OverlayMode};
pub use niri::{
    resolve_niri_socket_path, resolve_niri_socket_path_from_env, spawn_niri_awareness_from_env,
    spawn_niri_awareness_listener, CompositorAwarenessState, NiriListenerConfig,
    NiriListenerHandle, NiriStateTracker, FULLSCREEN_SIZE_TOLERANCE_PX, NIRI_SOCKET_ENV,
};

pub use geometry::{
    absolute_layer_drag_pos, clamp_layer_margins, clamp_poll_timeout_for_drag_grace,
    classify_drag_coord_mode, default_bottom_right_logical, effective_input_region,
    fractional_physical_size, guest_dock_position, layer_for_pet, layers_for_visit_stack,
    output_logical_size_from_mode, scale_factor_from_120, scaled_logical_size,
    should_recover_origin, DragLeaveDecision, DragStepOutcome, DragVelocityEstimator,
    LayerDragSession, SurfaceId, SurfaceLayer, BESIDE_DOCK_GAP_LOGICAL_PX,
    DRAG_LEAVE_GRACE_DURATION, DRAG_THRESHOLD_LOGICAL_PX, EDGE_DOCK_PADDING_LOGICAL_PX,
    FRACTIONAL_SCALE_DENOMINATOR, MAIN_SURFACE_NAMESPACE, MIN_EDGE_PEEK_LOGICAL_PX,
    MIN_EDGE_PEEK_RATIO, VISIT_GUEST_SURFACE_NAMESPACE,
};
pub use output::{
    derive_output_logical_size_and_scale, should_rebind_layer_surface, OutputAffinityTracker,
    OutputBinding, ResolvedOutputAffinity, TrackedOutput,
};
pub use popup::{
    apply_popup_positioner_spec, can_attach_popup_to_parent, compute_popup_positioner_spec,
    should_grab_popup_with_serial, should_promote_parent_keyboard_for_popup, ActivePopupSlot,
    PopupParentKind, PopupPositionerSpec, PopupSlotController, PopupUpdatePlan,
};
pub use shell::{
    build_xdg_activation_request, ActivationRequestSpec, RecentInputSerialTracker, ShellCommand,
    ShellCommandSender, ShellWaker, WaylandError, WaylandEvent, WaylandShell, WaylandShellConfig,
    DEFAULT_BOTTOM_RIGHT_PADDING,
};
pub use text_input::{
    inline_chat_cursor_rect, surrounding_text_window, ImeDoneOutcome, InlineChatAction,
    InlineChatController, MAX_INLINE_CHAT_TEXT_BYTES, MAX_WAYLAND_SURROUNDING_TEXT_BYTES,
};
