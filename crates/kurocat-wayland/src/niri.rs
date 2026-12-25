//! Optional Niri `$NIRI_SOCKET` `Compositor Awareness` adapter (ADR 0009).
//!
//! Provides a zero-extra-crate, version-tolerant JSON `EventStream` parser (`NiriStateTracker`)
//! and auto-reconnecting Unix domain socket client producing normalized [`CompositorAwarenessState`]
//! snapshots for `DaemonCore::on_compositor_event`.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::Value;

/// Environment variable pointing to the active Niri IPC Unix domain socket.
pub const NIRI_SOCKET_ENV: &str = "NIRI_SOCKET";

/// Maximum logical pixel tolerance when matching a Niri window's `tile_size` and `window_size`
/// against an output's logical dimensions to detect fullscreen coverage.
pub const FULLSCREEN_SIZE_TOLERANCE_PX: f64 = 2.0;

/// Maximum buffered line bytes on the Niri `EventStream` socket before discarding oversized input.
const MAX_STREAM_BUFFER_BYTES: usize = 2 * 1024 * 1024;

/// Normalized compositor-agnostic snapshot consumed by `DaemonCore::on_compositor_event`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CompositorAwarenessState {
    /// `true` while connected to a live compositor awareness socket (e.g. `$NIRI_SOCKET`).
    pub available: bool,
    /// `true` when Niri Overview is currently open.
    pub overview_open: bool,
    /// Connector names (e.g. `"eDP-1"`, `"DP-2"`) of outputs whose active workspace has a fullscreen window.
    pub fullscreen_outputs: BTreeSet<String>,
    /// Wayland `app_id` of the currently focused toplevel window, if any.
    pub focused_app_id: Option<String>,
    /// Per-output active window `app_id`s on each output's active workspace.
    pub active_output_app_ids: BTreeMap<String, Vec<String>>,
}

impl CompositorAwarenessState {
    /// Construct an inactive/disconnected `CompositorAwarenessState` (`available: false`).
    #[inline]
    pub fn unavailable() -> Self {
        Self::default()
    }
}

/// Configuration for the background `$NIRI_SOCKET` `EventStream` listener thread.
#[derive(Debug, Clone)]
pub struct NiriListenerConfig {
    pub socket_path: PathBuf,
    pub initial_backoff: Duration,
    pub max_backoff: Duration,
    pub read_poll_interval: Duration,
}

impl NiriListenerConfig {
    pub fn new(socket_path: PathBuf) -> Self {
        Self {
            socket_path,
            initial_backoff: Duration::from_millis(250),
            max_backoff: Duration::from_secs(2),
            read_poll_interval: Duration::from_millis(120),
        }
    }
}

/// Handle controlling the background `$NIRI_SOCKET` listener thread.
pub struct NiriListenerHandle {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl NiriListenerHandle {
    /// Signal the background `$NIRI_SOCKET` listener thread to exit and join cleanly.
    pub fn shutdown(mut self) {
        self.stop_and_join();
    }

    fn stop_and_join(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(join) = self.thread.take() {
            if join.thread().id() != thread::current().id() {
                let _ = join.join();
            }
        }
    }
}

impl Drop for NiriListenerHandle {
    fn drop(&mut self) {
        self.stop_and_join();
    }
}

/// Resolve an explicit `NIRI_SOCKET` environment string into a trimmed `PathBuf`.
pub fn resolve_niri_socket_path_from_env(raw: Option<&str>) -> Option<PathBuf> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

/// Resolve `$NIRI_SOCKET` from the process environment.
pub fn resolve_niri_socket_path() -> Option<PathBuf> {
    resolve_niri_socket_path_from_env(std::env::var(NIRI_SOCKET_ENV).ok().as_deref())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct NiriWorkspace {
    id: u64,
    output: Option<String>,
    is_active: bool,
    is_focused: bool,
    active_window_id: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
struct NiriWindow {
    id: u64,
    app_id: Option<String>,
    workspace_id: Option<u64>,
    is_focused: bool,
    is_floating: bool,
    is_fullscreen: Option<bool>,
    tile_size: Option<(f64, f64)>,
    window_size: Option<(i32, i32)>,
    window_offset_in_tile: Option<(f64, f64)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ParsedWindowLayout {
    is_fullscreen: Option<bool>,
    tile_size: Option<(f64, f64)>,
    window_size: Option<(i32, i32)>,
    window_offset_in_tile: Option<(f64, f64)>,
}

fn parse_f64_pair(val: Option<&Value>) -> Option<(f64, f64)> {
    let arr = val?.as_array()?;
    if arr.len() < 2 {
        return None;
    }
    let w = arr[0].as_f64()?;
    let h = arr[1].as_f64()?;
    if w.is_finite() && h.is_finite() {
        Some((w, h))
    } else {
        None
    }
}

fn parse_i32_pair(val: Option<&Value>) -> Option<(i32, i32)> {
    let arr = val?.as_array()?;
    if arr.len() < 2 {
        return None;
    }
    let w = arr[0]
        .as_i64()
        .and_then(|v| i32::try_from(v).ok())
        .or_else(|| arr[0].as_f64().map(|v| v.round() as i32))?;
    let h = arr[1]
        .as_i64()
        .and_then(|v| i32::try_from(v).ok())
        .or_else(|| arr[1].as_f64().map(|v| v.round() as i32))?;
    Some((w, h))
}

fn parse_window_layout(val: &Value) -> Option<ParsedWindowLayout> {
    let obj = val.as_object()?;
    Some(ParsedWindowLayout {
        is_fullscreen: obj.get("is_fullscreen").and_then(Value::as_bool),
        tile_size: parse_f64_pair(obj.get("tile_size")),
        window_size: parse_i32_pair(obj.get("window_size")),
        window_offset_in_tile: parse_f64_pair(obj.get("window_offset_in_tile")),
    })
}

fn parse_workspace(val: &Value) -> Option<NiriWorkspace> {
    let obj = val.as_object()?;
    let id = obj.get("id")?.as_u64()?;
    let output = obj
        .get("output")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let is_active = obj
        .get("is_active")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let is_focused = obj
        .get("is_focused")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let active_window_id = obj.get("active_window_id").and_then(Value::as_u64);
    Some(NiriWorkspace {
        id,
        output,
        is_active,
        is_focused,
        active_window_id,
    })
}

fn parse_window(val: &Value) -> Option<NiriWindow> {
    let obj = val.as_object()?;
    let id = obj.get("id")?.as_u64()?;
    let app_id = obj
        .get("app_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let workspace_id = obj.get("workspace_id").and_then(Value::as_u64);
    let is_focused = obj
        .get("is_focused")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let is_floating = obj
        .get("is_floating")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let layout = obj.get("layout").and_then(parse_window_layout);
    let is_fullscreen = obj
        .get("is_fullscreen")
        .and_then(Value::as_bool)
        .or_else(|| layout.and_then(|l| l.is_fullscreen));

    Some(NiriWindow {
        id,
        app_id,
        workspace_id,
        is_focused,
        is_floating,
        is_fullscreen,
        tile_size: layout.and_then(|l| l.tile_size),
        window_size: layout.and_then(|l| l.window_size),
        window_offset_in_tile: layout.and_then(|l| l.window_offset_in_tile),
    })
}

fn parse_output_entry(
    fallback_key: Option<&str>,
    val: &Value,
) -> Option<(String, Option<(u32, u32)>)> {
    let obj = val.as_object()?;
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .or(fallback_key)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();

    let logical = match obj.get("logical") {
        Some(Value::Object(log_obj)) => {
            let w = log_obj
                .get("width")
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok())
                .filter(|&v| v > 0);
            let h = log_obj
                .get("height")
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok())
                .filter(|&v| v > 0);
            match (w, h) {
                (Some(w), Some(h)) => Some((w, h)),
                _ => None,
            }
        }
        _ => None,
    };

    Some((name, logical))
}

fn is_window_fullscreen_on_output(win: &NiriWindow, output_logical: Option<(u32, u32)>) -> bool {
    if let Some(explicit) = win.is_fullscreen {
        return explicit;
    }
    if win.is_floating {
        return false;
    }
    let (Some((out_w, out_h)), Some((tile_w, tile_h)), Some((win_w, win_h))) =
        (output_logical, win.tile_size, win.window_size)
    else {
        return false;
    };
    if out_w == 0 || out_h == 0 || win_w <= 0 || win_h <= 0 {
        return false;
    }
    let out_wf = f64::from(out_w);
    let out_hf = f64::from(out_h);
    let tile_matches = (tile_w - out_wf).abs() <= FULLSCREEN_SIZE_TOLERANCE_PX
        && (tile_h - out_hf).abs() <= FULLSCREEN_SIZE_TOLERANCE_PX;
    let win_covers = (f64::from(win_w) - out_wf).abs() <= FULLSCREEN_SIZE_TOLERANCE_PX
        && (f64::from(win_h) - out_hf).abs() <= FULLSCREEN_SIZE_TOLERANCE_PX;
    tile_matches && win_covers
}

/// Tolerant Niri `26.04+` JSON state machine tracking outputs, workspaces, windows, and Overview.
#[derive(Debug, Clone, Default)]
pub struct NiriStateTracker {
    available: bool,
    overview_open: bool,
    outputs: BTreeMap<String, (u32, u32)>,
    workspaces: BTreeMap<u64, NiriWorkspace>,
    windows: BTreeMap<u64, NiriWindow>,
    outputs_refresh_requested: bool,
}

impl NiriStateTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Clear tracked session state before a fresh `$NIRI_SOCKET` connection.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Seed or update an output's logical `(width, height)` directly.
    pub fn upsert_output_logical_size(&mut self, name: &str, width: u32, height: u32) {
        let clean = name.trim();
        if !clean.is_empty() && width > 0 && height > 0 {
            self.outputs.insert(clean.to_string(), (width, height));
        }
    }

    /// Returns `true` when an event referenced an unknown output connector or config reload,
    /// indicating the socket client should issue a one-shot `"Outputs"` query.
    pub fn take_outputs_refresh_needed(&mut self) -> bool {
        let missing_active_output = self
            .workspaces
            .values()
            .filter(|ws| ws.is_active)
            .filter_map(|ws| ws.output.as_deref())
            .any(|out| !self.outputs.contains_key(out));
        let needed = self.outputs_refresh_requested || missing_active_output;
        self.outputs_refresh_requested = false;
        needed
    }

    /// Parse and apply a single newline-delimited JSON frame from `$NIRI_SOCKET`.
    ///
    /// Unknown event variants or malformed lines are ignored safely without error.
    pub fn apply_json_line(&mut self, line: &str) -> bool {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return false;
        }
        let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
            return false;
        };
        self.apply_json_value(&value)
    }

    /// Apply a parsed JSON [`Value`] from `$NIRI_SOCKET`.
    pub fn apply_json_value(&mut self, value: &Value) -> bool {
        let Some(obj) = value.as_object() else {
            return false;
        };

        // 1. Reply wrapper: `{"Ok": "Handled"}` or `{"Ok": {"Outputs": ...}}` or `{"Err": ...}`
        if let Some(ok_val) = obj.get("Ok") {
            if ok_val.as_str() == Some("Handled") {
                self.available = true;
                return true;
            }
            if let Some(ok_obj) = ok_val.as_object() {
                let mut handled = false;
                if let Some(outputs_val) = ok_obj.get("Outputs") {
                    self.apply_outputs_payload(outputs_val, true);
                    handled = true;
                }
                if let Some(ws_arr) = ok_obj.get("Workspaces").and_then(Value::as_array) {
                    self.replace_workspaces(ws_arr);
                    handled = true;
                }
                if let Some(win_arr) = ok_obj.get("Windows").and_then(Value::as_array) {
                    self.replace_windows(win_arr);
                    handled = true;
                }
                if let Some(ov_open) = ok_obj
                    .get("OverviewState")
                    .and_then(Value::as_object)
                    .and_then(|o| o.get("is_open"))
                    .and_then(Value::as_bool)
                {
                    self.overview_open = ov_open;
                    handled = true;
                }
                if handled {
                    self.available = true;
                }
                return handled;
            }
            return false;
        }

        if obj.contains_key("Err") {
            return false;
        }

        // 2. EventStream incremental variants (plus direct `"Outputs"` objects if passed standalone)
        self.available = true;

        if let Some(ws_arr) = obj
            .get("WorkspacesChanged")
            .and_then(Value::as_object)
            .and_then(|o| o.get("workspaces"))
            .and_then(Value::as_array)
        {
            self.replace_workspaces(ws_arr);
            return true;
        }

        if let Some(act_obj) = obj.get("WorkspaceActivated").and_then(Value::as_object) {
            if let Some(id) = act_obj.get("id").and_then(Value::as_u64) {
                let focused = act_obj
                    .get("focused")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let target_output = self.workspaces.get(&id).and_then(|ws| ws.output.clone());
                for ws in self.workspaces.values_mut() {
                    if target_output.is_some() && ws.output == target_output {
                        ws.is_active = ws.id == id;
                    } else if ws.id == id {
                        ws.is_active = true;
                    }
                    if focused {
                        ws.is_focused = ws.id == id;
                    }
                }
                return true;
            }
        }

        if let Some(aw_obj) = obj
            .get("WorkspaceActiveWindowChanged")
            .and_then(Value::as_object)
        {
            if let Some(ws_id) = aw_obj.get("workspace_id").and_then(Value::as_u64) {
                let active_win_id = aw_obj.get("active_window_id").and_then(Value::as_u64);
                if let Some(ws) = self.workspaces.get_mut(&ws_id) {
                    ws.active_window_id = active_win_id;
                }
                return true;
            }
        }

        if let Some(win_arr) = obj
            .get("WindowsChanged")
            .and_then(Value::as_object)
            .and_then(|o| o.get("windows"))
            .and_then(Value::as_array)
        {
            self.replace_windows(win_arr);
            return true;
        }

        if let Some(win_val) = obj
            .get("WindowOpenedOrChanged")
            .and_then(Value::as_object)
            .and_then(|o| o.get("window"))
        {
            if let Some(win) = parse_window(win_val) {
                if win.is_focused {
                    for existing in self.windows.values_mut() {
                        existing.is_focused = false;
                    }
                    if let Some(ws_id) = win.workspace_id {
                        if let Some(ws) = self.workspaces.get_mut(&ws_id) {
                            ws.active_window_id = Some(win.id);
                        }
                    }
                }
                self.windows.insert(win.id, win);
                return true;
            }
        }

        if let Some(closed_id) = obj
            .get("WindowClosed")
            .and_then(Value::as_object)
            .and_then(|o| o.get("id"))
            .and_then(Value::as_u64)
        {
            self.windows.remove(&closed_id);
            for ws in self.workspaces.values_mut() {
                if ws.active_window_id == Some(closed_id) {
                    ws.active_window_id = None;
                }
            }
            return true;
        }

        if let Some(focus_obj) = obj.get("WindowFocusChanged").and_then(Value::as_object) {
            let focused_id = focus_obj.get("id").and_then(Value::as_u64);
            let mut focused_ws_id = None;
            for win in self.windows.values_mut() {
                win.is_focused = Some(win.id) == focused_id;
                if win.is_focused {
                    focused_ws_id = win.workspace_id;
                }
            }
            if let (Some(fid), Some(ws_id)) = (focused_id, focused_ws_id) {
                if let Some(ws) = self.workspaces.get_mut(&ws_id) {
                    ws.active_window_id = Some(fid);
                }
            }
            return true;
        }

        if let Some(changes_arr) = obj
            .get("WindowLayoutsChanged")
            .and_then(Value::as_object)
            .and_then(|o| o.get("changes"))
            .and_then(Value::as_array)
        {
            for pair in changes_arr {
                let Some(items) = pair.as_array() else {
                    continue;
                };
                if items.len() < 2 {
                    continue;
                }
                let Some(win_id) = items[0].as_u64() else {
                    continue;
                };
                let Some(layout) = parse_window_layout(&items[1]) else {
                    continue;
                };
                if let Some(win) = self.windows.get_mut(&win_id) {
                    if let Some(fs) = layout.is_fullscreen {
                        win.is_fullscreen = Some(fs);
                    }
                    win.tile_size = layout.tile_size;
                    win.window_size = layout.window_size;
                    win.window_offset_in_tile = layout.window_offset_in_tile;
                }
            }
            return true;
        }

        if let Some(ov_open) = obj
            .get("OverviewOpenedOrClosed")
            .and_then(Value::as_object)
            .and_then(|o| o.get("is_open"))
            .and_then(Value::as_bool)
        {
            self.overview_open = ov_open;
            return true;
        }

        if let Some(outputs_payload) = obj.get("OutputsChanged") {
            let inner = outputs_payload
                .as_object()
                .and_then(|o| o.get("outputs"))
                .unwrap_or(outputs_payload);
            self.apply_outputs_payload(inner, true);
            return true;
        }

        if obj.contains_key("OutputConfigChanged") || obj.contains_key("ConfigLoaded") {
            self.outputs_refresh_requested = true;
            return false;
        }

        // Unknown / future Niri event variants (e.g. CastsChanged, TouchpadToggled, future Niri 27+)
        false
    }

    fn replace_workspaces(&mut self, items: &[Value]) {
        self.workspaces.clear();
        for item in items {
            if let Some(ws) = parse_workspace(item) {
                self.workspaces.insert(ws.id, ws);
            }
        }
    }

    fn replace_windows(&mut self, items: &[Value]) {
        self.windows.clear();
        for item in items {
            if let Some(win) = parse_window(item) {
                self.windows.insert(win.id, win);
            }
        }
    }

    fn apply_outputs_payload(&mut self, payload: &Value, replace_all: bool) {
        if replace_all {
            self.outputs.clear();
        }
        match payload {
            Value::Object(map) => {
                for (key, val) in map {
                    if let Some((name, logical)) = parse_output_entry(Some(key), val) {
                        if let Some(dims) = logical {
                            self.outputs.insert(name, dims);
                        } else {
                            self.outputs.remove(&name);
                        }
                    }
                }
            }
            Value::Array(arr) => {
                for val in arr {
                    if let Some((name, logical)) = parse_output_entry(None, val) {
                        if let Some(dims) = logical {
                            self.outputs.insert(name, dims);
                        } else {
                            self.outputs.remove(&name);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn effective_active_window_for_workspace(&self, ws: &NiriWorkspace) -> Option<&NiriWindow> {
        if let Some(focused_on_ws) = self
            .windows
            .values()
            .find(|w| w.workspace_id == Some(ws.id) && w.is_focused)
        {
            return Some(focused_on_ws);
        }
        ws.active_window_id
            .and_then(|id| self.windows.get(&id))
            .filter(|w| w.workspace_id.is_none_or(|wid| wid == ws.id))
    }

    /// Project the current normalized [`CompositorAwarenessState`].
    pub fn project_state(&self) -> CompositorAwarenessState {
        if !self.available {
            return CompositorAwarenessState::unavailable();
        }

        let focused_app_id = self
            .windows
            .values()
            .find(|w| w.is_focused)
            .and_then(|w| w.app_id.clone());

        let mut fullscreen_outputs = BTreeSet::new();
        let mut active_output_app_ids: BTreeMap<String, Vec<String>> = BTreeMap::new();

        for ws in self.workspaces.values().filter(|ws| ws.is_active) {
            let Some(out_name) = ws.output.as_deref() else {
                continue;
            };
            let Some(active_win) = self.effective_active_window_for_workspace(ws) else {
                continue;
            };

            let out_dims = self.outputs.get(out_name).copied();
            if is_window_fullscreen_on_output(active_win, out_dims) {
                fullscreen_outputs.insert(out_name.to_string());
            }

            if let Some(app_id) = &active_win.app_id {
                let entry = active_output_app_ids
                    .entry(out_name.to_string())
                    .or_default();
                if !entry.iter().any(|existing| existing == app_id) {
                    entry.push(app_id.clone());
                }
            }
        }

        CompositorAwarenessState {
            available: true,
            overview_open: self.overview_open,
            fullscreen_outputs,
            focused_app_id,
            active_output_app_ids,
        }
    }
}

fn query_niri_outputs_snapshot(socket_path: &Path) -> Option<String> {
    let mut stream = UnixStream::connect(socket_path).ok()?;
    let _ = stream.set_write_timeout(Some(Duration::from_millis(400)));
    let _ = stream.set_read_timeout(Some(Duration::from_millis(400)));
    stream.write_all(b"\"Outputs\"\n").ok()?;
    stream.flush().ok()?;
    let _ = stream.shutdown(Shutdown::Write);

    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.contains(&b'\n') || buf.len() >= MAX_STREAM_BUFFER_BYTES {
                    break;
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }

    let line_end = buf.iter().position(|&b| b == b'\n').unwrap_or(buf.len());
    std::str::from_utf8(&buf[..line_end])
        .ok()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn sleep_interruptible(stop: &AtomicBool, duration: Duration) {
    let deadline = Instant::now() + duration;
    while !stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let step = (deadline - now).min(Duration::from_millis(25));
        thread::sleep(step);
    }
}

/// Spawn a background `$NIRI_SOCKET` `EventStream` listener thread with automatic reconnect backoff.
pub fn spawn_niri_awareness_listener<F>(
    config: NiriListenerConfig,
    mut on_state: F,
) -> io::Result<NiriListenerHandle>
where
    F: FnMut(CompositorAwarenessState) + Send + 'static,
{
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop);

    let thread = thread::Builder::new()
        .name("kurocat-niri-ipc".to_string())
        .spawn(move || {
            let mut backoff = config.initial_backoff.max(Duration::from_millis(10));
            let max_backoff = config.max_backoff.max(backoff);
            let poll_interval = config.read_poll_interval.max(Duration::from_millis(10));
            let mut last_emitted: Option<CompositorAwarenessState> = None;

            while !thread_stop.load(Ordering::Relaxed) {
                let mut tracker = NiriStateTracker::new();
                if let Some(outputs_line) = query_niri_outputs_snapshot(&config.socket_path) {
                    tracker.apply_json_line(&outputs_line);
                }

                let mut stream = match UnixStream::connect(&config.socket_path) {
                    Ok(s) => s,
                    Err(err) => {
                        tracing::debug!(
                            "Niri socket {} not reachable ({err}); retrying with backoff",
                            config.socket_path.display()
                        );
                        sleep_interruptible(&thread_stop, backoff);
                        backoff = (backoff * 2).min(max_backoff);
                        continue;
                    }
                };

                let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
                let _ = stream.set_read_timeout(Some(poll_interval));

                if let Err(err) = stream
                    .write_all(b"\"EventStream\"\n")
                    .and_then(|()| stream.flush())
                {
                    tracing::debug!("failed requesting Niri EventStream: {err}");
                    sleep_interruptible(&thread_stop, backoff);
                    backoff = (backoff * 2).min(max_backoff);
                    continue;
                }

                let mut pending: Vec<u8> = Vec::with_capacity(4096);
                let mut chunk = [0u8; 4096];
                let mut got_stream_traffic = false;
                let mut last_outputs_query: Option<Instant> = None;

                while !thread_stop.load(Ordering::Relaxed) {
                    match stream.read(&mut chunk) {
                        Ok(0) => {
                            tracing::debug!(
                                "Niri EventStream socket {} closed (EOF)",
                                config.socket_path.display()
                            );
                            break;
                        }
                        Ok(n) => {
                            if pending.len() + n > MAX_STREAM_BUFFER_BYTES {
                                pending.clear();
                            }
                            pending.extend_from_slice(&chunk[..n]);

                            let mut parsed_any_line = false;
                            while let Some(nl_pos) = pending.iter().position(|&b| b == b'\n') {
                                if let Ok(line) = std::str::from_utf8(&pending[..nl_pos]) {
                                    tracker.apply_json_line(line);
                                    parsed_any_line = true;
                                }
                                pending.drain(..=nl_pos);
                            }

                            if parsed_any_line && tracker.project_state().available {
                                got_stream_traffic = true;
                                backoff = config.initial_backoff.max(Duration::from_millis(10));

                                if tracker.take_outputs_refresh_needed()
                                    && last_outputs_query
                                        .is_none_or(|t| t.elapsed() >= Duration::from_millis(500))
                                {
                                    last_outputs_query = Some(Instant::now());
                                    if let Some(outputs_line) =
                                        query_niri_outputs_snapshot(&config.socket_path)
                                    {
                                        tracker.apply_json_line(&outputs_line);
                                    }
                                }

                                let next = tracker.project_state();
                                if last_emitted.as_ref() != Some(&next) {
                                    last_emitted = Some(next.clone());
                                    on_state(next);
                                }
                            }
                        }
                        Err(err)
                            if matches!(
                                err.kind(),
                                io::ErrorKind::WouldBlock
                                    | io::ErrorKind::TimedOut
                                    | io::ErrorKind::Interrupted
                            ) =>
                        {
                            continue;
                        }
                        Err(err) => {
                            tracing::debug!(
                                "Niri EventStream read error on {}: {err}",
                                config.socket_path.display()
                            );
                            break;
                        }
                    }
                }

                if thread_stop.load(Ordering::Relaxed) {
                    break;
                }

                if got_stream_traffic && last_emitted.as_ref().is_some_and(|prev| prev.available) {
                    let unavailable = CompositorAwarenessState::unavailable();
                    last_emitted = Some(unavailable.clone());
                    on_state(unavailable);
                }

                sleep_interruptible(&thread_stop, backoff);
                backoff = (backoff * 2).min(max_backoff);
            }
        })?;

    Ok(NiriListenerHandle {
        stop,
        thread: Some(thread),
    })
}

/// Auto-activate Niri `Compositor Awareness` when `$NIRI_SOCKET` is set, degrading silently
/// (returning `None` with zero errors) on non-Niri compositors where `$NIRI_SOCKET` is absent.
pub fn spawn_niri_awareness_from_env<F>(on_state: F) -> Option<NiriListenerHandle>
where
    F: FnMut(CompositorAwarenessState) + Send + 'static,
{
    let socket_path = resolve_niri_socket_path()?;
    match spawn_niri_awareness_listener(NiriListenerConfig::new(socket_path), on_state) {
        Ok(handle) => Some(handle),
        Err(err) => {
            tracing::debug!("failed spawning Niri Compositor Awareness listener: {err}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::sync::mpsc;
    use std::thread;
    use std::time::Instant;
    use tempfile::tempdir;

    #[test]
    fn niri_26_04_json_payloads_detect_fullscreen_overview_app_ids_and_ignore_unknown_events() {
        let mut tracker = NiriStateTracker::new();

        // 1. Handshake + Outputs snapshot (real Niri 26.04 schema with dual monitors + 1 DPMS-off monitor)
        tracker.apply_json_line(r#"{"Ok":"Handled"}"#);
        tracker.apply_json_line(
            r#"{"Ok":{"Outputs":{
                "eDP-1":{"name":"eDP-1","make":"CSOT","model":"0x142B","logical":{"x":0,"y":0,"width":1440,"height":900,"scale":2.6666666666666665,"transform":"Normal"}},
                "DP-2":{"name":"DP-2","make":"LG","model":"UltraFine","logical":{"x":1440,"y":0,"width":2560,"height":1440,"scale":1.5,"transform":"Normal"}},
                "HDMI-A-1":{"name":"HDMI-A-1","make":"Sony","model":"TV","logical":null}
            }}}"#,
        );

        // 2. Initial EventStream dump: WorkspacesChanged + WindowsChanged + OverviewOpenedOrClosed + unknown 26.04/future variants
        tracker.apply_json_line(
            r#"{"WorkspacesChanged":{"workspaces":[
                {"id":1,"idx":1,"name":null,"output":"eDP-1","is_urgent":false,"is_active":true,"is_focused":true,"active_window_id":3},
                {"id":2,"idx":1,"name":"media","output":"DP-2","is_urgent":false,"is_active":true,"is_focused":false,"active_window_id":10}
            ]}}"#,
        );
        // Window 3 on eDP-1 is normal tiled (with top bar + outer gaps: 1431 x 851 on 1440 x 900 -> NOT fullscreen)
        // Window 10 on DP-2 is fullscreen mpv (2560 x 1440 on 2560 x 1440 -> FULLSCREEN on DP-2 even though unfocused!)
        // Window 11 on eDP-1 is floating 1440 x 900 -> floating windows must NOT count as fullscreen
        tracker.apply_json_line(
            r#"{"WindowsChanged":{"windows":[
                {"id":3,"title":"Code","app_id":"antigravity-app","pid":1901,"workspace_id":1,"is_focused":true,"is_floating":false,"is_urgent":false,"layout":{"pos_in_scrolling_layout":[1,1],"tile_size":[1431.0,850.875],"window_size":[1431,851],"tile_pos_in_workspace_view":null,"window_offset_in_tile":[0.0,0.0]}},
                {"id":10,"title":"Movie","app_id":"mpv","pid":2200,"workspace_id":2,"is_focused":false,"is_floating":false,"is_urgent":false,"layout":{"pos_in_scrolling_layout":[1,1],"tile_size":[2560.0,1440.0],"window_size":[2560,1440],"tile_pos_in_workspace_view":null,"window_offset_in_tile":[0.0,0.0]}},
                {"id":11,"title":"Float","app_id":"imv","pid":2300,"workspace_id":1,"is_focused":false,"is_floating":true,"is_urgent":false,"layout":{"pos_in_scrolling_layout":null,"tile_size":[1440.0,900.0],"window_size":[1440,900],"tile_pos_in_workspace_view":[0.0,0.0],"window_offset_in_tile":[0.0,0.0]}}
            ]}}"#,
        );
        tracker.apply_json_line(r#"{"OverviewOpenedOrClosed":{"is_open":false}}"#);
        tracker.apply_json_line(r#"{"CastsChanged":{"casts":[]}}"#);
        tracker.apply_json_line(r#"{"FutureNiri27QuantumEvent":{"nested":[1,true,"safe"]}}"#);
        tracker.apply_json_line("not even valid json {{{");

        let s1 = tracker.project_state();
        assert!(s1.available);
        assert!(!s1.overview_open);
        assert_eq!(s1.fullscreen_outputs, BTreeSet::from(["DP-2".to_string()]));
        assert_eq!(s1.focused_app_id.as_deref(), Some("antigravity-app"));
        assert_eq!(
            s1.active_output_app_ids.get("eDP-1"),
            Some(&vec!["antigravity-app".to_string()])
        );
        assert_eq!(
            s1.active_output_app_ids.get("DP-2"),
            Some(&vec!["mpv".to_string()])
        );

        // 3. Window 3 on eDP-1 enters fullscreen via WindowLayoutsChanged (fractional rounding within <= 2px: 1440 x 899)
        tracker.apply_json_line(
            r#"{"WindowLayoutsChanged":{"changes":[[3,{"pos_in_scrolling_layout":[1,1],"tile_size":[1440.0,900.0],"window_size":[1440,899],"tile_pos_in_workspace_view":null,"window_offset_in_tile":[0.0,0.375]}]]}}"#,
        );
        let s2 = tracker.project_state();
        assert_eq!(
            s2.fullscreen_outputs,
            BTreeSet::from(["DP-2".to_string(), "eDP-1".to_string()])
        );

        // 4. Bordered single-column window covering output tile_size (1440x900) but inset by 4px border (window_size 1432x892) is NOT fullscreen
        tracker.apply_json_line(
            r#"{"WindowLayoutsChanged":{"changes":[[3,{"pos_in_scrolling_layout":[1,1],"tile_size":[1440.0,900.0],"window_size":[1432,892],"tile_pos_in_workspace_view":null,"window_offset_in_tile":[4.0,4.0]}]]}}"#,
        );
        assert_eq!(
            tracker.project_state().fullscreen_outputs,
            BTreeSet::from(["DP-2".to_string()])
        );

        // 5. Explicit future/optional `is_fullscreen: true` also triggers fullscreen even before layout resize settles
        tracker.apply_json_line(
            r#"{"WindowOpenedOrChanged":{"window":{"id":99,"title":"Game","app_id":"steam_app_730","workspace_id":1,"is_focused":true,"is_floating":false,"is_fullscreen":true,"layout":{"tile_size":[1280.0,720.0],"window_size":[1280,720],"window_offset_in_tile":[80.0,90.0]}}}}"#,
        );
        let s3 = tracker.project_state();
        assert_eq!(s3.focused_app_id.as_deref(), Some("steam_app_730"));
        assert!(s3.fullscreen_outputs.contains("eDP-1"));

        // 6. Closing window 99 + switching focus back to window 3 + closing window 10 clears fullscreen on both outputs
        tracker.apply_json_line(r#"{"WindowClosed":{"id":99}}"#);
        tracker.apply_json_line(r#"{"WindowFocusChanged":{"id":3}}"#);
        tracker.apply_json_line(
            r#"{"WorkspaceActiveWindowChanged":{"workspace_id":1,"active_window_id":3}}"#,
        );
        tracker.apply_json_line(r#"{"WindowClosed":{"id":10}}"#);
        let s4 = tracker.project_state();
        assert!(s4.fullscreen_outputs.is_empty());
        assert_eq!(s4.focused_app_id.as_deref(), Some("antigravity-app"));

        // 7. Overview open -> close transitions
        tracker.apply_json_line(r#"{"OverviewOpenedOrClosed":{"is_open":true}}"#);
        assert!(tracker.project_state().overview_open);
        tracker.apply_json_line(r#"{"OverviewOpenedOrClosed":{"is_open":false}}"#);
        assert!(!tracker.project_state().overview_open);

        // 8. Inactive workspace with a fullscreen window does NOT mark output fullscreen until WorkspaceActivated
        tracker.apply_json_line(
            r#"{"WorkspacesChanged":{"workspaces":[
                {"id":1,"idx":1,"output":"eDP-1","is_active":true,"is_focused":true,"active_window_id":3},
                {"id":5,"idx":2,"output":"eDP-1","is_active":false,"is_focused":false,"active_window_id":50}
            ]}}"#,
        );
        tracker.apply_json_line(
            r#"{"WindowOpenedOrChanged":{"window":{"id":50,"app_id":"mpv","workspace_id":5,"is_focused":false,"is_floating":false,"layout":{"tile_size":[1440.0,900.0],"window_size":[1440,900],"window_offset_in_tile":[0.0,0.0]}}}}"#,
        );
        assert!(
            !tracker.project_state().fullscreen_outputs.contains("eDP-1"),
            "fullscreen window on inactive workspace must not trigger fullscreen hide"
        );
        tracker.apply_json_line(r#"{"WorkspaceActivated":{"id":5,"focused":true}}"#);
        assert!(tracker.project_state().fullscreen_outputs.contains("eDP-1"));
        tracker.apply_json_line(r#"{"WorkspaceActivated":{"id":1,"focused":true}}"#);
        assert!(!tracker.project_state().fullscreen_outputs.contains("eDP-1"));
    }

    #[test]
    fn unix_socket_listener_streams_events_degrades_on_disconnect_and_reconnects_with_backoff() {
        assert_eq!(resolve_niri_socket_path_from_env(None), None);
        assert_eq!(resolve_niri_socket_path_from_env(Some("   ")), None);

        let dir = tempdir().expect("create temp dir");
        let sock_path = dir.path().join("mock-niri.sock");

        // Unreachable socket initially -> degrades silently without error and connects once server binds!
        let (tx, rx) = mpsc::channel::<CompositorAwarenessState>();
        let cfg = NiriListenerConfig {
            socket_path: sock_path.clone(),
            initial_backoff: Duration::from_millis(25),
            max_backoff: Duration::from_millis(80),
            read_poll_interval: Duration::from_millis(25),
        };
        let handle = spawn_niri_awareness_listener(cfg, move |state| {
            let _ = tx.send(state);
        })
        .expect("spawn listener against initially absent socket");

        // Nothing emitted while socket does not exist
        assert!(rx.recv_timeout(Duration::from_millis(60)).is_err());

        // Start Mock Niri Server #1
        let server_sock_1 = sock_path.clone();
        let server1 = thread::spawn(move || {
            let listener = UnixListener::bind(&server_sock_1).expect("bind server1");
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().expect("accept server1");
                let mut line = String::new();
                BufReader::new(stream.try_clone().unwrap())
                    .read_line(&mut line)
                    .unwrap();
                if line.trim() == r#""Outputs""# {
                    stream
                        .write_all(
                            br#"{"Ok":{"Outputs":{"eDP-1":{"name":"eDP-1","logical":{"width":1440,"height":900}}}}}"#,
                        )
                        .unwrap();
                    stream.write_all(b"\n").unwrap();
                } else if line.trim() == r#""EventStream""# {
                    stream
                        .write_all(
                            concat!(
                                r#"{"Ok":"Handled"}"#,
                                "\n",
                                r#"{"WorkspacesChanged":{"workspaces":[{"id":1,"output":"eDP-1","is_active":true,"is_focused":true,"active_window_id":7}]}}"#,
                                "\n",
                                r#"{"WindowsChanged":{"windows":[{"id":7,"app_id":"mpv","workspace_id":1,"is_focused":true,"is_floating":false,"layout":{"tile_size":[1440.0,900.0],"window_size":[1440,900],"window_offset_in_tile":[0.0,0.0]}}]}}"#,
                                "\n",
                                r#"{"OverviewOpenedOrClosed":{"is_open":false}}"#,
                                "\n",
                            )
                            .as_bytes(),
                        )
                        .unwrap();
                    stream.flush().unwrap();
                    thread::sleep(Duration::from_millis(80));
                    // Drop stream + unlink socket to simulate Niri restart / disconnect
                    break;
                }
            }
            let _ = std::fs::remove_file(&server_sock_1);
        });

        let wait_until = |pred: &dyn Fn(&CompositorAwarenessState) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                if let Ok(state) = rx.recv_timeout(Duration::from_millis(50)) {
                    if pred(&state) {
                        return state;
                    }
                }
            }
            panic!("timed out waiting for expected CompositorAwarenessState");
        };

        let connected1 = wait_until(&|s| {
            s.available
                && s.fullscreen_outputs.contains("eDP-1")
                && s.focused_app_id.as_deref() == Some("mpv")
        });
        assert!(connected1.available);

        server1.join().unwrap();

        // Disconnect must emit available=false so DaemonCore never leaves surfaces stuck hidden
        let disconnected = wait_until(&|s| !s.available);
        assert!(!disconnected.available);
        assert!(disconnected.fullscreen_outputs.is_empty());

        // Start Mock Niri Server #2 on the same socket path -> client reconnects automatically!
        let server_sock_2 = sock_path.clone();
        let server2 = thread::spawn(move || {
            let listener = UnixListener::bind(&server_sock_2).expect("bind server2");
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().expect("accept server2");
                let mut line = String::new();
                BufReader::new(stream.try_clone().unwrap())
                    .read_line(&mut line)
                    .unwrap();
                if line.trim() == r#""Outputs""# {
                    stream
                        .write_all(
                            br#"{"Ok":{"Outputs":{"eDP-1":{"name":"eDP-1","logical":{"width":1440,"height":900}}}}}"#,
                        )
                        .unwrap();
                    stream.write_all(b"\n").unwrap();
                } else if line.trim() == r#""EventStream""# {
                    stream
                        .write_all(
                            concat!(
                                r#"{"Ok":"Handled"}"#,
                                "\n",
                                r#"{"OverviewOpenedOrClosed":{"is_open":true}}"#,
                                "\n",
                            )
                            .as_bytes(),
                        )
                        .unwrap();
                    stream.flush().unwrap();
                    thread::sleep(Duration::from_millis(120));
                    break;
                }
            }
        });

        let reconnected = wait_until(&|s| s.available && s.overview_open);
        assert!(reconnected.available);
        assert!(reconnected.overview_open);
        assert!(
            reconnected.fullscreen_outputs.is_empty(),
            "reconnect must reset stale fullscreen state from previous session"
        );

        handle.shutdown();
        server2.join().unwrap();
    }
}
