//! Zero-new-dependency `zwlr_foreign_toplevel_management_v1` `Compositor Awareness` backend (ADR 0012).
//!
//! Tracks per-toplevel Wayland `app_id`, `output_enter` / `output_leave`, and double-buffered
//! `fullscreen`, `activated`, and `minimized` states until atomic `done` commits, projecting
//! normalized [`CompositorAwarenessState`] snapshots for Hyprland, Sway, River, and LabWC.
//!
//! Trigger semantics (ADR 0012):
//! - `overview_open` is always `false` (`zwlr_foreign_toplevel_management_v1` has no overview state).
//! - `fullscreen_outputs` lists every resolved `wl_output` connector name that currently hosts at
//!   least one **non-minimized** toplevel with `fullscreen == true`.
//! - `focused_app_id` reflects the most recently `activated` **non-minimized** toplevel's `app_id`.
//! - `active_output_app_ids` is strictly empty: because the protocol does not expose workspace
//!   visibility, `niriHideAppIds` matches ONLY the currently `activated` focused window, never
//!   unfocused or background windows sitting on inactive workspaces.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::Hash;

use smithay_client_toolkit::reexports::protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_handle_v1::State as WlrForeignToplevelState;

use crate::niri::CompositorAwarenessState;

/// Decoded `zwlr_foreign_toplevel_handle_v1::Event::State` flags for a single toplevel window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ForeignToplevelFlags {
    pub maximized: bool,
    pub minimized: bool,
    pub activated: bool,
    pub fullscreen: bool,
}

/// Decode a Wayland `zwlr_foreign_toplevel_handle_v1::Event::State` byte array
/// (native-endian `u32` enum entries) into [`ForeignToplevelFlags`].
///
/// Unknown future state discriminants or trailing partial bytes are ignored safely.
pub fn parse_foreign_toplevel_state_bytes(bytes: &[u8]) -> ForeignToplevelFlags {
    let mut flags = ForeignToplevelFlags::default();
    for chunk in bytes.chunks_exact(4) {
        let raw = u32::from_ne_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        match WlrForeignToplevelState::try_from(raw) {
            Ok(WlrForeignToplevelState::Maximized) => flags.maximized = true,
            Ok(WlrForeignToplevelState::Minimized) => flags.minimized = true,
            Ok(WlrForeignToplevelState::Activated) => flags.activated = true,
            Ok(WlrForeignToplevelState::Fullscreen) => flags.fullscreen = true,
            _ => {}
        }
    }
    flags
}

/// Encode a slice of [`WlrForeignToplevelState`] variants into a native-endian Wayland `state` array.
pub fn encode_foreign_toplevel_states(states: &[WlrForeignToplevelState]) -> Vec<u8> {
    let mut out = Vec::with_capacity(states.len() * 4);
    for &state in states {
        out.extend_from_slice(&(state as u32).to_ne_bytes());
    }
    out
}

fn normalize_app_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TrackedForeignToplevel<O: Eq + Hash + Clone> {
    /// Committed Wayland `app_id` (updated atomically on `done`).
    app_id: Option<String>,
    /// Committed `wl_output` keys this toplevel has entered (updated atomically on `done`).
    outputs: HashSet<O>,
    /// Committed state flags (updated atomically on `done`).
    flags: ForeignToplevelFlags,
    /// Monotonic sequence number bumped when a toplevel commits `activated == true`,
    /// ensuring deterministic tie-breaking during out-of-order focus handoff.
    activation_seq: u64,

    /// Pending `app_id` staged since the last `done` (`Some(None)` clears `app_id`).
    pending_app_id: Option<Option<String>>,
    /// Pending `wl_output` set staged by `output_enter` / `output_leave` before `done`.
    pending_outputs: HashSet<O>,
    /// Pending `state` flags staged since the last `done`.
    pending_flags: Option<ForeignToplevelFlags>,
}

impl<O: Eq + Hash + Clone> Default for TrackedForeignToplevel<O> {
    fn default() -> Self {
        Self {
            app_id: None,
            outputs: HashSet::new(),
            flags: ForeignToplevelFlags::default(),
            activation_seq: 0,
            pending_app_id: None,
            pending_outputs: HashSet::new(),
            pending_flags: None,
        }
    }
}

/// Pure, headless-testable state reducer for `zwlr_foreign_toplevel_management_v1`.
///
/// Generic over toplevel handle key `T` and `wl_output` key `O` so live Wayland `ObjectId`s and
/// pure integer test IDs share the exact same implementation.
#[derive(Debug, Clone)]
pub struct ForeignToplevelTracker<T: Eq + Hash + Clone = u64, O: Eq + Hash + Clone = u32> {
    available: bool,
    output_names: HashMap<O, String>,
    toplevels: HashMap<T, TrackedForeignToplevel<O>>,
    next_activation_seq: u64,
}

impl<T: Eq + Hash + Clone, O: Eq + Hash + Clone> Default for ForeignToplevelTracker<T, O> {
    fn default() -> Self {
        Self::new(false)
    }
}

impl<T: Eq + Hash + Clone, O: Eq + Hash + Clone> ForeignToplevelTracker<T, O> {
    /// Construct a new tracker (`available = true` when `zwlr_foreign_toplevel_manager_v1` is bound).
    pub fn new(available: bool) -> Self {
        Self {
            available,
            output_names: HashMap::new(),
            toplevels: HashMap::new(),
            next_activation_seq: 1,
        }
    }

    /// Returns `true` while `zwlr_foreign_toplevel_manager_v1` is bound and not `finished`.
    #[inline]
    pub const fn is_available(&self) -> bool {
        self.available
    }

    /// Explicitly mark manager availability (clearing tracked toplevels if set to `false`).
    pub fn set_available(&mut self, available: bool) {
        self.available = available;
        if !available {
            self.toplevels.clear();
        }
    }

    /// Number of currently tracked live `zwlr_foreign_toplevel_handle_v1` entries.
    #[inline]
    pub fn tracked_toplevel_count(&self) -> usize {
        self.toplevels.len()
    }

    /// Synchronize the map of known `wl_output` keys to resolved connector names
    /// (e.g. `"eDP-1"`, `"DP-2"`), re-resolving any outputs whose connector names
    /// arrived after `output_enter` without erasing not-yet-named `wl_output` handles.
    ///
    /// Destroyed outputs must be pruned explicitly via [`Self::remove_output`] on `output_destroyed`.
    /// Returns `true` if `output_names` changed.
    pub fn sync_output_names(&mut self, outputs: impl IntoIterator<Item = (O, String)>) -> bool {
        let mut next_map = HashMap::new();
        for (key, raw_name) in outputs {
            let clean = raw_name.trim();
            if !clean.is_empty() {
                next_map.insert(key, clean.to_string());
            }
        }

        let changed = self.output_names != next_map;
        self.output_names = next_map;
        changed
    }

    /// Insert or update a single `wl_output` connector name (useful for incremental updates & tests).
    pub fn upsert_output_name(&mut self, output: O, name: impl AsRef<str>) -> bool {
        let clean = name.as_ref().trim();
        if clean.is_empty() {
            return false;
        }
        let next = clean.to_string();
        if self.output_names.get(&output) == Some(&next) {
            false
        } else {
            self.output_names.insert(output, next);
            true
        }
    }

    /// Remove a destroyed `wl_output` key and prune it from all tracked toplevels.
    pub fn remove_output(&mut self, output: &O) -> bool {
        let mut changed = self.output_names.remove(output).is_some();
        for entry in self.toplevels.values_mut() {
            if entry.outputs.remove(output) {
                changed = true;
            }
            entry.pending_outputs.remove(output);
        }
        changed
    }

    /// Record `zwlr_foreign_toplevel_manager_v1::Event::Toplevel`.
    pub fn on_toplevel_created(&mut self, toplevel: T) {
        self.available = true;
        self.toplevels.entry(toplevel).or_default();
    }

    /// Stage `zwlr_foreign_toplevel_handle_v1::Event::AppId` (double-buffered until `done`).
    pub fn on_app_id(&mut self, toplevel: &T, raw_app_id: &str) {
        if let Some(entry) = self.toplevels.get_mut(toplevel) {
            entry.pending_app_id = Some(normalize_app_id(raw_app_id));
        }
    }

    /// Stage `zwlr_foreign_toplevel_handle_v1::Event::OutputEnter` (double-buffered until `done`).
    pub fn on_output_enter(&mut self, toplevel: &T, output: O) {
        if let Some(entry) = self.toplevels.get_mut(toplevel) {
            entry.pending_outputs.insert(output);
        }
    }

    /// Stage `zwlr_foreign_toplevel_handle_v1::Event::OutputLeave` (double-buffered until `done`).
    pub fn on_output_leave(&mut self, toplevel: &T, output: &O) {
        if let Some(entry) = self.toplevels.get_mut(toplevel) {
            entry.pending_outputs.remove(output);
        }
    }

    /// Stage `zwlr_foreign_toplevel_handle_v1::Event::State` from raw wire bytes (until `done`).
    pub fn on_state_bytes(&mut self, toplevel: &T, state_bytes: &[u8]) {
        self.on_state_flags(toplevel, parse_foreign_toplevel_state_bytes(state_bytes));
    }

    /// Stage decoded [`ForeignToplevelFlags`] (double-buffered until `done`).
    pub fn on_state_flags(&mut self, toplevel: &T, flags: ForeignToplevelFlags) {
        if let Some(entry) = self.toplevels.get_mut(toplevel) {
            entry.pending_flags = Some(flags);
        }
    }

    /// Commit all pending double-buffered properties on `zwlr_foreign_toplevel_handle_v1::Event::Done`.
    ///
    /// Returns `true` if the toplevel's committed state changed.
    pub fn on_done(&mut self, toplevel: &T) -> bool {
        let Some(entry) = self.toplevels.get_mut(toplevel) else {
            return false;
        };

        let mut changed = false;

        if let Some(next_app_id) = entry.pending_app_id.take() {
            if entry.app_id != next_app_id {
                entry.app_id = next_app_id;
                changed = true;
            }
        }

        if entry.outputs != entry.pending_outputs {
            entry.outputs = entry.pending_outputs.clone();
            changed = true;
        }

        if let Some(next_flags) = entry.pending_flags.take() {
            let was_activated = entry.flags.activated;
            if entry.flags != next_flags {
                entry.flags = next_flags;
                changed = true;
            }
            if next_flags.activated && (!was_activated || entry.activation_seq == 0) {
                entry.activation_seq = self.next_activation_seq;
                self.next_activation_seq = self.next_activation_seq.saturating_add(1);
            } else if !next_flags.activated {
                entry.activation_seq = 0;
            }
        }

        changed
    }

    /// Remove a destroyed toplevel on `zwlr_foreign_toplevel_handle_v1::Event::Closed`.
    ///
    /// Returns `true` if the toplevel existed.
    pub fn on_toplevel_closed(&mut self, toplevel: &T) -> bool {
        self.toplevels.remove(toplevel).is_some()
    }

    /// Tear down manager state on `zwlr_foreign_toplevel_manager_v1::Event::Finished`.
    pub fn on_manager_finished(&mut self) {
        self.available = false;
        self.toplevels.clear();
    }

    /// Project the current normalized [`CompositorAwarenessState`].
    pub fn project_state(&self) -> CompositorAwarenessState {
        if !self.available {
            return CompositorAwarenessState::unavailable();
        }

        let mut fullscreen_outputs = BTreeSet::new();
        for entry in self.toplevels.values() {
            if entry.flags.fullscreen && !entry.flags.minimized {
                for out_key in &entry.outputs {
                    if let Some(name) = self.output_names.get(out_key) {
                        fullscreen_outputs.insert(name.clone());
                    }
                }
            }
        }

        let focused_app_id = self
            .toplevels
            .values()
            .filter(|entry| entry.flags.activated && !entry.flags.minimized)
            .max_by_key(|entry| entry.activation_seq)
            .and_then(|entry| entry.app_id.clone());

        CompositorAwarenessState {
            available: true,
            overview_open: false,
            fullscreen_outputs,
            focused_app_id,
            // Explicitly empty: foreign-toplevel lacks workspace visibility, so hidden app IDs
            // must trigger ONLY on the currently `activated` focused window (ADR 0012).
            active_output_app_ids: BTreeMap::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_wlr_state_bytes_and_ignores_unknown_or_truncated_entries() {
        let mut bytes = encode_foreign_toplevel_states(&[
            WlrForeignToplevelState::Activated,
            WlrForeignToplevelState::Fullscreen,
        ]);
        // Unknown future state value 99 + 2 trailing truncated bytes
        bytes.extend_from_slice(&99_u32.to_ne_bytes());
        bytes.extend_from_slice(&[0xAA, 0xBB]);

        let flags = parse_foreign_toplevel_state_bytes(&bytes);
        assert_eq!(
            flags,
            ForeignToplevelFlags {
                maximized: false,
                minimized: false,
                activated: true,
                fullscreen: true,
            }
        );
    }

    #[test]
    fn double_buffers_pending_events_until_done_and_projects_per_output_fullscreen_and_focused_app()
    {
        let mut tracker = ForeignToplevelTracker::<u64, u32>::new(true);
        tracker.sync_output_names([(10, "eDP-1".to_string()), (20, "DP-2".to_string())]);

        // Empty desktop with bound manager still reports available=true, overview_open=false
        assert_eq!(
            tracker.project_state(),
            CompositorAwarenessState {
                available: true,
                overview_open: false,
                fullscreen_outputs: BTreeSet::new(),
                focused_app_id: None,
                active_output_app_ids: BTreeMap::new(),
            }
        );

        // 1. Create toplevel #1 (`mpv` fullscreen + activated on DP-2):
        //    Before `on_done`, committed snapshot MUST remain unchanged!
        tracker.on_toplevel_created(1);
        tracker.on_app_id(&1, "  mpv  ");
        tracker.on_output_enter(&1, 20);
        tracker.on_state_bytes(
            &1,
            &encode_foreign_toplevel_states(&[
                WlrForeignToplevelState::Fullscreen,
                WlrForeignToplevelState::Activated,
            ]),
        );
        assert!(
            tracker.project_state().fullscreen_outputs.is_empty(),
            "pending state must not leak before Event::Done"
        );
        assert_eq!(tracker.project_state().focused_app_id, None);

        // `on_done` commits atomically
        assert!(tracker.on_done(&1));
        assert_eq!(
            tracker.project_state(),
            CompositorAwarenessState {
                available: true,
                overview_open: false,
                fullscreen_outputs: BTreeSet::from(["DP-2".to_string()]),
                focused_app_id: Some("mpv".to_string()),
                active_output_app_ids: BTreeMap::new(),
            }
        );

        // 2. Minimizing fullscreen `mpv` clears BOTH fullscreen_outputs AND focused_app_id!
        tracker.on_state_bytes(
            &1,
            &encode_foreign_toplevel_states(&[
                WlrForeignToplevelState::Fullscreen,
                WlrForeignToplevelState::Activated,
                WlrForeignToplevelState::Minimized,
            ]),
        );
        assert!(tracker.on_done(&1));
        assert!(
            tracker.project_state().fullscreen_outputs.is_empty(),
            "minimized fullscreen toplevel must never hide the pet"
        );
        assert_eq!(
            tracker.project_state().focused_app_id,
            None,
            "minimized toplevel must never report as focused_app_id"
        );

        // 3. Unminimizing `mpv` while unfocused (`activated = false`) restores fullscreen on DP-2,
        //    while focused toplevel #2 (`foot` on eDP-1) drives focused_app_id and active_output_app_ids stays empty!
        tracker.on_state_bytes(
            &1,
            &encode_foreign_toplevel_states(&[WlrForeignToplevelState::Fullscreen]),
        );
        tracker.on_done(&1);

        tracker.on_toplevel_created(2);
        tracker.on_app_id(&2, "foot");
        tracker.on_output_enter(&2, 10);
        tracker.on_state_bytes(
            &2,
            &encode_foreign_toplevel_states(&[WlrForeignToplevelState::Activated]),
        );
        tracker.on_done(&2);

        // Background toplevel #3 (`obs` unfocused on eDP-1 / workspace 2) MUST NOT appear in
        // focused_app_id or active_output_app_ids!
        tracker.on_toplevel_created(3);
        tracker.on_app_id(&3, "com.obsproject.Studio");
        tracker.on_output_enter(&3, 10);
        tracker.on_state_bytes(
            &3,
            &encode_foreign_toplevel_states(&[WlrForeignToplevelState::Maximized]),
        );
        tracker.on_done(&3);

        let snap = tracker.project_state();
        assert_eq!(
            snap.fullscreen_outputs,
            BTreeSet::from(["DP-2".to_string()])
        );
        assert_eq!(snap.focused_app_id.as_deref(), Some("foot"));
        assert!(
            snap.active_output_app_ids.is_empty(),
            "foreign-toplevel backend must keep active_output_app_ids empty so unfocused apps never hide"
        );

        // 4. Out-of-order focus handoff: #3 commits Activated BEFORE #2 commits deactivation -> newest #3 wins!
        tracker.on_state_bytes(
            &3,
            &encode_foreign_toplevel_states(&[
                WlrForeignToplevelState::Maximized,
                WlrForeignToplevelState::Activated,
            ]),
        );
        tracker.on_done(&3);
        assert_eq!(
            tracker.project_state().focused_app_id.as_deref(),
            Some("com.obsproject.Studio")
        );

        tracker.on_state_bytes(&2, &[]);
        tracker.on_done(&2);
        assert_eq!(
            tracker.project_state().focused_app_id.as_deref(),
            Some("com.obsproject.Studio")
        );
    }

    #[test]
    fn handles_multi_output_enter_leave_late_connector_naming_close_and_manager_finished_cleanup() {
        let mut tracker = ForeignToplevelTracker::<u64, u32>::new(true);

        // 1. Toplevel enters output 30 BEFORE OutputState has resolved connector name `"HDMI-A-1"`
        tracker.on_toplevel_created(7);
        tracker.on_app_id(&7, "steam_app_730");
        tracker.on_output_enter(&7, 30);
        tracker.on_state_bytes(
            &7,
            &encode_foreign_toplevel_states(&[
                WlrForeignToplevelState::Fullscreen,
                WlrForeignToplevelState::Activated,
            ]),
        );
        tracker.on_done(&7);
        assert!(tracker.project_state().fullscreen_outputs.is_empty());
        assert_eq!(
            tracker.project_state().focused_app_id.as_deref(),
            Some("steam_app_730")
        );

        // OutputState resolves output 30 -> `"output-30"` initially, then `"HDMI-A-1"` via xdg-output
        assert!(tracker.upsert_output_name(30, "output-30"));
        assert_eq!(
            tracker.project_state().fullscreen_outputs,
            BTreeSet::from(["output-30".to_string()])
        );
        assert!(
            tracker.sync_output_names([(10, "eDP-1".to_string()), (30, "HDMI-A-1".to_string()),])
        );
        assert_eq!(
            tracker.project_state().fullscreen_outputs,
            BTreeSet::from(["HDMI-A-1".to_string()])
        );

        // 2. Multi-output span (`output_enter` on eDP-1, then `output_leave` from HDMI-A-1)
        tracker.on_output_enter(&7, 10);
        tracker.on_done(&7);
        assert_eq!(
            tracker.project_state().fullscreen_outputs,
            BTreeSet::from(["HDMI-A-1".to_string(), "eDP-1".to_string()])
        );

        tracker.on_output_leave(&7, &30);
        // Still buffered until Done
        assert!(tracker
            .project_state()
            .fullscreen_outputs
            .contains("HDMI-A-1"));
        tracker.on_done(&7);
        assert_eq!(
            tracker.project_state().fullscreen_outputs,
            BTreeSet::from(["eDP-1".to_string()])
        );

        // 3. Hot-unplugging output 10 via `remove_output` prunes stale output immediately even without output_leave
        assert!(tracker.remove_output(&10));
        assert!(tracker.project_state().fullscreen_outputs.is_empty());

        // Re-enter output 30, then close toplevel #7 (`Event::Closed`) -> cleans up completely
        tracker.on_output_enter(&7, 30);
        tracker.on_done(&7);
        assert_eq!(tracker.tracked_toplevel_count(), 1);
        assert!(tracker.on_toplevel_closed(&7));
        assert!(!tracker.on_toplevel_closed(&7));
        assert_eq!(tracker.tracked_toplevel_count(), 0);
        assert!(tracker.project_state().fullscreen_outputs.is_empty());
        assert_eq!(tracker.project_state().focused_app_id, None);

        // 4. `Event::Finished` marks tracker unavailable and purges any remaining handles
        tracker.on_toplevel_created(8);
        tracker.on_app_id(&8, "mpv");
        tracker.on_done(&8);
        assert_eq!(tracker.tracked_toplevel_count(), 1);
        tracker.on_manager_finished();
        assert!(!tracker.is_available());
        assert_eq!(tracker.tracked_toplevel_count(), 0);
        assert_eq!(
            tracker.project_state(),
            CompositorAwarenessState::unavailable()
        );
    }

    #[test]
    fn multi_monitor_startup_and_hotplug_race_preserves_unlisted_output_enter_until_named() {
        let mut tracker = ForeignToplevelTracker::<u64, u32>::new(true);

        // 1. Committed toplevel #1 enters `out_B` (20) and commits Fullscreen BEFORE `out_B` has
        //    finished `wl_output.done` / `OutputState::info(&out_B)`, while uncommitted toplevel #2
        //    has `out_B` staged in `pending_outputs`.
        tracker.on_toplevel_created(1);
        tracker.on_app_id(&1, "mpv");
        tracker.on_output_enter(&1, 20);
        tracker.on_state_bytes(
            &1,
            &encode_foreign_toplevel_states(&[
                WlrForeignToplevelState::Fullscreen,
                WlrForeignToplevelState::Activated,
            ]),
        );
        assert!(tracker.on_done(&1));

        tracker.on_toplevel_created(2);
        tracker.on_app_id(&2, "gamescope");
        tracker.on_output_enter(&2, 20);
        tracker.on_state_bytes(
            &2,
            &encode_foreign_toplevel_states(&[WlrForeignToplevelState::Fullscreen]),
        );

        // 2. `out_A` (10) fires `new_output` first, running `sync_output_names` with ONLY `out_A`:
        //    this MUST NOT erase `out_B` (20) from toplevel #1's `outputs` or toplevel #2's `pending_outputs`!
        assert!(tracker.sync_output_names([(10, "eDP-1".to_string())]));
        assert!(tracker.project_state().fullscreen_outputs.is_empty());

        // 3. `out_B` (20) later finishes `wl_output.done` and gets named `"DP-2"` via `sync_output_names`:
        //    fullscreen toplevel #1 on `out_B` MUST immediately appear in `fullscreen_outputs`!
        assert!(tracker.sync_output_names([(10, "eDP-1".to_string()), (20, "DP-2".to_string())]));
        assert_eq!(
            tracker.project_state().fullscreen_outputs,
            BTreeSet::from(["DP-2".to_string()])
        );

        // Toplevel #2's staged `pending_outputs` for `out_B` was also preserved intact across the race.
        tracker.on_toplevel_closed(&1);
        assert!(tracker.project_state().fullscreen_outputs.is_empty());
        assert!(tracker.on_done(&2));
        assert_eq!(
            tracker.project_state().fullscreen_outputs,
            BTreeSet::from(["DP-2".to_string()])
        );

        // 4. Only `remove_output(&20)` (on `OutputHandler::output_destroyed`) prunes `out_B` permanently.
        assert!(tracker.remove_output(&20));
        assert!(tracker.project_state().fullscreen_outputs.is_empty());
        assert!(tracker.sync_output_names([(10, "eDP-1".to_string()), (20, "DP-2".to_string())]));
        assert!(
            tracker.project_state().fullscreen_outputs.is_empty(),
            "destroyed output pruned via remove_output must not resurrect without a new output_enter"
        );
    }
}
