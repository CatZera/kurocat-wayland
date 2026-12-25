//! Compositor-agnostic Wayland `wl_output` tracking and `Output Affinity` resolution (ADR 0009).
//!
//! Tracks all connected Wayland `wl_output` globals by registry global ID and connector name
//! (e.g. `eDP-1`, `DP-2`), resolves explicit `zwlr_layer_surface_v1` output bindings for
//! `ProfileSettings::display_id`, falls back non-destructively on hot-unplug without overwriting
//! the user's saved `displayId`, and automatically migrates back when the bound monitor reconnects.

use std::collections::BTreeMap;

use kurocat_core::{normalize_display_id, ConnectedOutput, OverlayMode};

use crate::geometry::output_logical_size_from_mode;

/// Snapshot of a single Wayland `wl_output` global tracked by `WaylandShell`.
#[derive(Debug, Clone, PartialEq)]
pub struct TrackedOutput {
    /// Wayland registry global name (`OutputInfo::id`).
    pub global_id: u32,
    /// Connector name (e.g. `"eDP-1"`, `"DP-2"`).
    pub name: String,
    /// Optional human-readable monitor description / make & model.
    pub description: Option<String>,
    /// Logical `(width, height)` once active (`> 0`).
    pub logical_size: Option<(u32, u32)>,
    /// Effective scale factor (`> 0.0`).
    pub scale: f64,
}

/// Target `wl_output` binding used when creating a `zwlr_layer_surface_v1` `Overlay Surface`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutputBinding {
    /// `create_layer_surface(..., None)`: compositor chooses the focused/active output.
    CompositorChosen {
        /// `true` when saved `displayId` is `Some(...)` but currently disconnected (hot-unplug fallback).
        is_fallback: bool,
    },
    /// `create_layer_surface(..., Some(&wl_output))`: explicitly pinned to a connected output.
    Pinned { global_id: u32, name: String },
}

/// Resolved `Output Affinity` state across all currently tracked `wl_output` globals.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedOutputAffinity {
    /// Deduplicated list of currently active connected outputs.
    pub connected_outputs: Vec<ConnectedOutput>,
    /// Target `zwlr_layer_surface_v1` output binding (`None` when zero active outputs exist).
    pub desired_binding: Option<OutputBinding>,
    /// Connector name of the output currently hosting (or targeted to host) the primary `Overlay Surface`.
    pub active_output: Option<String>,
    /// Logical `(width, height)` of the active output.
    pub active_logical_size: Option<(u32, u32)>,
}

/// Derive logical `(width, height)` and effective fractional/integer scale factor from Wayland
/// `zxdg_output_v1` logical dimensions, `wl_output` physical mode, integer scale, and transform.
pub fn derive_output_logical_size_and_scale(
    xdg_logical_size: Option<(i32, i32)>,
    mode_dimensions: Option<(i32, i32)>,
    integer_scale_factor: i32,
    rotated_90_or_270: bool,
) -> Option<((u32, u32), f64)> {
    let phys_dims = mode_dimensions.and_then(|(mw, mh)| {
        if mw > 0 && mh > 0 {
            if rotated_90_or_270 {
                Some((mh as u32, mw as u32))
            } else {
                Some((mw as u32, mh as u32))
            }
        } else {
            None
        }
    });

    let logical_dims = xdg_logical_size
        .and_then(|(lw, lh)| {
            if lw > 0 && lh > 0 {
                Some((lw as u32, lh as u32))
            } else {
                None
            }
        })
        .or_else(|| {
            mode_dimensions.and_then(|(mw, mh)| {
                output_logical_size_from_mode(mw, mh, integer_scale_factor, rotated_90_or_270)
            })
        })?;

    let scale = if let Some((phys_w, _)) = phys_dims {
        let raw = f64::from(phys_w) / f64::from(logical_dims.0.max(1));
        ((raw * 10_000.0).round() / 10_000.0).max(0.25)
    } else {
        f64::from(integer_scale_factor.max(1))
    };

    Some((logical_dims, scale))
}

/// Returns `true` when a currently mapped surface needs to be unmapped and rebound to match
/// `desired_binding` (`false` in `OverlayMode::GracefulFallback`).
pub fn should_rebind_layer_surface(
    overlay_mode: OverlayMode,
    current_binding: Option<&OutputBinding>,
    desired_binding: Option<&OutputBinding>,
    force_auto_remap: bool,
) -> bool {
    if overlay_mode != OverlayMode::OverlaySurface {
        return false;
    }
    match (current_binding, desired_binding) {
        (_, None) => true,
        (None, Some(_)) => true,
        (Some(curr), Some(next)) => {
            if curr != next {
                true
            } else {
                force_auto_remap && matches!(next, OutputBinding::CompositorChosen { .. })
            }
        }
    }
}

/// Pure, deterministic state tracker for multi-monitor `Output Affinity`.
#[derive(Debug, Clone, Default)]
pub struct OutputAffinityTracker {
    preferred_display_id: Option<String>,
    outputs: BTreeMap<u32, TrackedOutput>,
    main_entered_outputs: Vec<u32>,
    last_entered_output_name: Option<String>,
}

impl OutputAffinityTracker {
    /// Construct a new tracker initialized with `preferred_display_id` (`ProfileSettings::display_id`).
    pub fn new(preferred_display_id: Option<String>) -> Self {
        Self {
            preferred_display_id: normalize_display_id(preferred_display_id.as_deref()),
            outputs: BTreeMap::new(),
            main_entered_outputs: Vec::new(),
            last_entered_output_name: None,
        }
    }

    /// Saved `Output Affinity` connector preference (`None` = `Auto`).
    #[inline]
    pub fn preferred_display_id(&self) -> Option<&str> {
        self.preferred_display_id.as_deref()
    }

    /// Update the user's `Output Affinity` preference, returning `true` if it changed.
    pub fn set_preferred_display_id(&mut self, display_id: Option<String>) -> bool {
        let normalized = normalize_display_id(display_id.as_deref());
        if self.preferred_display_id != normalized {
            self.preferred_display_id = normalized;
            self.last_entered_output_name = None;
            true
        } else {
            false
        }
    }

    /// Insert or update a Wayland `wl_output` global.
    pub fn upsert_output(&mut self, output: TrackedOutput) {
        self.outputs.insert(output.global_id, output);
    }

    /// Remove a destroyed Wayland `wl_output` global by registry ID.
    pub fn remove_output(&mut self, global_id: u32) -> Option<TrackedOutput> {
        self.main_entered_outputs.retain(|&id| id != global_id);
        self.outputs.remove(&global_id)
    }

    /// Replace the full set of tracked `wl_output` globals atomically.
    pub fn replace_outputs(&mut self, outputs: impl IntoIterator<Item = TrackedOutput>) {
        self.outputs.clear();
        for out in outputs {
            self.outputs.insert(out.global_id, out);
        }
        self.main_entered_outputs
            .retain(|id| self.outputs.contains_key(id));
    }

    /// Returns `true` when `SurfaceId::Main` has received at least one active `wl_surface.enter`.
    #[inline]
    pub fn has_main_surface_enter(&self) -> bool {
        self.main_entered_outputs.iter().any(|id| {
            self.outputs
                .get(id)
                .and_then(|o| o.logical_size)
                .is_some_and(|(w, h)| w > 0 && h > 0)
        })
    }

    /// Record `wl_surface.enter` for `SurfaceId::Main`.
    pub fn on_main_surface_enter(&mut self, global_id: u32) {
        if let Some(out) = self.outputs.get(&global_id) {
            if !self.main_entered_outputs.contains(&global_id) {
                self.main_entered_outputs.push(global_id);
            }
            if let Some(primary_id) = self.main_entered_outputs.first() {
                if let Some(primary_out) = self.outputs.get(primary_id) {
                    self.last_entered_output_name = Some(primary_out.name.clone());
                }
            } else {
                self.last_entered_output_name = Some(out.name.clone());
            }
        }
    }

    /// Record `wl_surface.leave` for `SurfaceId::Main`.
    pub fn on_main_surface_leave(&mut self, global_id: u32) {
        self.main_entered_outputs.retain(|&id| id != global_id);
        if let Some(primary_id) = self.main_entered_outputs.first() {
            if let Some(primary_out) = self.outputs.get(primary_id) {
                self.last_entered_output_name = Some(primary_out.name.clone());
            }
        }
    }

    /// Clear tracked `wl_surface.enter` outputs when `SurfaceId::Main` unmaps.
    pub fn clear_main_surface_enter(&mut self) {
        self.main_entered_outputs.clear();
    }

    /// Resolve connected outputs, target `OutputBinding`, active connector name, and active bounds.
    pub fn resolve(&self) -> ResolvedOutputAffinity {
        let mut deduped: Vec<&TrackedOutput> = Vec::with_capacity(self.outputs.len());
        for out in self.outputs.values() {
            let Some((lw, lh)) = out.logical_size else {
                continue;
            };
            if lw == 0 || lh == 0 {
                continue;
            }
            if let Some(existing) = deduped.iter_mut().find(|prev| prev.name == out.name) {
                *existing = out;
            } else {
                deduped.push(out);
            }
        }

        let connected_outputs: Vec<ConnectedOutput> = deduped
            .iter()
            .filter_map(|out| {
                let (lw, lh) = out.logical_size?;
                Some(ConnectedOutput {
                    name: out.name.clone(),
                    description: out.description.clone(),
                    logical_width: lw,
                    logical_height: lh,
                    scale: out.scale,
                })
            })
            .collect();

        if deduped.is_empty() {
            return ResolvedOutputAffinity {
                connected_outputs,
                desired_binding: None,
                active_output: None,
                active_logical_size: None,
            };
        }

        let entered_active = || -> &TrackedOutput {
            for entered_id in &self.main_entered_outputs {
                if let Some(raw) = self.outputs.get(entered_id) {
                    if let Some(matched) = deduped.iter().copied().find(|o| o.name == raw.name) {
                        return matched;
                    }
                }
            }
            if let Some(last_name) = self.last_entered_output_name.as_deref() {
                if let Some(matched) = deduped.iter().copied().find(|o| o.name == last_name) {
                    return matched;
                }
            }
            deduped[0]
        };

        let (desired_binding, active) = if let Some(pref) = self.preferred_display_id.as_deref() {
            if let Some(pinned) = deduped.iter().copied().find(|o| o.name == pref) {
                (
                    OutputBinding::Pinned {
                        global_id: pinned.global_id,
                        name: pinned.name.clone(),
                    },
                    pinned,
                )
            } else {
                (
                    OutputBinding::CompositorChosen { is_fallback: true },
                    entered_active(),
                )
            }
        } else {
            (
                OutputBinding::CompositorChosen { is_fallback: false },
                entered_active(),
            )
        };

        ResolvedOutputAffinity {
            connected_outputs,
            desired_binding: Some(desired_binding),
            active_output: Some(active.name.clone()),
            active_logical_size: active.logical_size,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_edp1(global_id: u32) -> TrackedOutput {
        TrackedOutput {
            global_id,
            name: "eDP-1".to_string(),
            description: Some("BOE 14\" 3840x2400".to_string()),
            logical_size: Some((1440, 900)),
            scale: 2.6667,
        }
    }

    fn sample_dp2(global_id: u32) -> TrackedOutput {
        TrackedOutput {
            global_id,
            name: "DP-2".to_string(),
            description: Some("LG UltraFine 27\"".to_string()),
            logical_size: Some((2560, 1440)),
            scale: 1.5,
        }
    }

    #[test]
    fn derives_fractional_integer_and_rotated_output_scales_accurately() {
        // Niri 2.6667x (3840x2400 physical -> 1440x900 logical)
        assert_eq!(
            derive_output_logical_size_and_scale(Some((1440, 900)), Some((3840, 2400)), 3, false),
            Some(((1440, 900), 2.6667))
        );
        // 1.5x fractional scale (3840x2160 physical -> 2560x1440 logical)
        assert_eq!(
            derive_output_logical_size_and_scale(Some((2560, 1440)), Some((3840, 2160)), 2, false),
            Some(((2560, 1440), 1.5))
        );
        // 90-degree rotated 2.0x output (3840x2160 physical -> 1080x1920 logical)
        assert_eq!(
            derive_output_logical_size_and_scale(Some((1080, 1920)), Some((3840, 2160)), 2, true),
            Some(((1080, 1920), 2.0))
        );
        // Fallback without zxdg_output_v1 uses physical mode / integer scale
        assert_eq!(
            derive_output_logical_size_and_scale(None, Some((3840, 2160)), 2, false),
            Some(((1920, 1080), 2.0))
        );
        // Sleeping 0x0 output returns None
        assert_eq!(
            derive_output_logical_size_and_scale(Some((0, 0)), None, 1, false),
            None
        );
    }

    #[test]
    fn auto_mode_follows_compositor_chosen_entered_output_and_handles_overlap() {
        let mut tracker = OutputAffinityTracker::new(None);
        tracker.upsert_output(sample_edp1(10));
        tracker.upsert_output(sample_dp2(20));

        // Before wl_surface.enter, Auto uses CompositorChosen and defaults initial bounds to primary output
        let r0 = tracker.resolve();
        assert_eq!(r0.connected_outputs.len(), 2);
        assert_eq!(
            r0.desired_binding,
            Some(OutputBinding::CompositorChosen { is_fallback: false })
        );
        assert_eq!(r0.active_output.as_deref(), Some("eDP-1"));
        assert_eq!(r0.active_logical_size, Some((1440, 900)));

        // Compositor maps Main onto focused DP-2 -> wl_surface.enter(20)
        tracker.on_main_surface_enter(20);
        let r1 = tracker.resolve();
        assert_eq!(r1.active_output.as_deref(), Some("DP-2"));
        assert_eq!(r1.active_logical_size, Some((2560, 1440)));

        // Edge-peek overhang briefly enters adjacent eDP-1 (10), then leaves eDP-1 (10): primary stays DP-2
        tracker.on_main_surface_enter(10);
        assert_eq!(tracker.resolve().active_output.as_deref(), Some("DP-2"));
        tracker.on_main_surface_leave(10);
        assert_eq!(tracker.resolve().active_output.as_deref(), Some("DP-2"));

        // Leaving DP-2 after entering eDP-1 switches active output to eDP-1
        tracker.on_main_surface_enter(10);
        tracker.on_main_surface_leave(20);
        assert_eq!(tracker.resolve().active_output.as_deref(), Some("eDP-1"));

        // Re-enter DP-2, then temporarily unmap Main (0-FPS Compositor Awareness hide):
        // active_output must remain DP-2 while hidden so fullscreen state never flickers!
        tracker.on_main_surface_enter(20);
        tracker.on_main_surface_leave(10);
        assert_eq!(tracker.resolve().active_output.as_deref(), Some("DP-2"));
        tracker.clear_main_surface_enter();
        assert!(!tracker.has_main_surface_enter());
        assert_eq!(
            tracker.resolve().active_output.as_deref(),
            Some("DP-2"),
            "temporary 0-FPS unmap must remember last entered output in Auto mode"
        );
    }

    #[test]
    fn pinned_output_survives_hot_unplug_falls_back_non_destructively_and_auto_migrates_on_reconnect(
    ) {
        let mut tracker = OutputAffinityTracker::new(Some("  DP-2 ".to_string()));
        assert_eq!(tracker.preferred_display_id(), Some("DP-2"));

        tracker.upsert_output(sample_edp1(10));
        tracker.upsert_output(sample_dp2(20));

        // 1. Both outputs connected -> explicitly pins to DP-2 (global_id = 20)
        let pinned = tracker.resolve();
        assert_eq!(
            pinned.desired_binding,
            Some(OutputBinding::Pinned {
                global_id: 20,
                name: "DP-2".to_string(),
            })
        );
        assert_eq!(pinned.active_output.as_deref(), Some("DP-2"));
        assert_eq!(pinned.active_logical_size, Some((2560, 1440)));

        // 2. Hot-unplug DP-2 -> temporarily falls back to eDP-1 WITHOUT overwriting saved displayId!
        tracker.remove_output(20);
        assert_eq!(
            tracker.preferred_display_id(),
            Some("DP-2"),
            "hot-unplug must never overwrite saved displayId"
        );
        let fallback = tracker.resolve();
        assert_eq!(fallback.connected_outputs.len(), 1);
        assert_eq!(fallback.connected_outputs[0].name, "eDP-1");
        assert_eq!(
            fallback.desired_binding,
            Some(OutputBinding::CompositorChosen { is_fallback: true })
        );
        assert_eq!(fallback.active_output.as_deref(), Some("eDP-1"));
        assert_eq!(fallback.active_logical_size, Some((1440, 900)));
        assert!(should_rebind_layer_surface(
            OverlayMode::OverlaySurface,
            pinned.desired_binding.as_ref(),
            fallback.desired_binding.as_ref(),
            false,
        ));

        // 3. Reconnect DP-2 (new Wayland global_id = 35) -> automatically migrates back to Pinned(DP-2)!
        tracker.upsert_output(sample_dp2(35));
        let reconnected = tracker.resolve();
        assert_eq!(
            reconnected.desired_binding,
            Some(OutputBinding::Pinned {
                global_id: 35,
                name: "DP-2".to_string(),
            })
        );
        assert_eq!(reconnected.active_output.as_deref(), Some("DP-2"));
        assert_eq!(reconnected.active_logical_size, Some((2560, 1440)));
        assert!(should_rebind_layer_surface(
            OverlayMode::OverlaySurface,
            fallback.desired_binding.as_ref(),
            reconnected.desired_binding.as_ref(),
            false,
        ));

        // 4. Out-of-order dock hotplug race: new global_id = 48 arrives before old global_id = 35 removes
        tracker.upsert_output(sample_dp2(48));
        assert_eq!(tracker.resolve().connected_outputs.len(), 2);
        tracker.remove_output(35);
        let after_race = tracker.resolve();
        assert_eq!(
            after_race.desired_binding,
            Some(OutputBinding::Pinned {
                global_id: 48,
                name: "DP-2".to_string(),
            })
        );

        // 5. Graceful Fallback (GNOME xdg_toplevel) never triggers layer-surface unmap/rebind
        assert!(!should_rebind_layer_surface(
            OverlayMode::GracefulFallback,
            fallback.desired_binding.as_ref(),
            reconnected.desired_binding.as_ref(),
            true,
        ));

        // 6. Selecting Auto clears displayId and triggers remap back to CompositorChosen
        assert!(tracker.set_preferred_display_id(None));
        assert_eq!(tracker.preferred_display_id(), None);
        let auto_again = tracker.resolve();
        assert_eq!(
            auto_again.desired_binding,
            Some(OutputBinding::CompositorChosen { is_fallback: false })
        );
        assert!(should_rebind_layer_surface(
            OverlayMode::OverlaySurface,
            after_race.desired_binding.as_ref(),
            auto_again.desired_binding.as_ref(),
            true,
        ));
    }
}
